//! A game started without its prepared files (or waiting to auto-download/extract
//! `horizon-resources.zip` on iOS): shows status/progress, accepts a clipboard URL
//! or private GitHub repo config, extracts local zips from `Documents/` or
//! `Documents/Inbox/`, and hands off to the loader in the same event loop.
use super::*;
use horizon_client::clipboard::{Clipboard, SystemClipboard};
use horizon_client::no_resources::{Action, DOWNLOAD_URL, NoResources};
use std::io::{Read, Write};
use std::sync::mpsc;
use winit::event::MouseButton;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResourcesSource {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    token: Option<String>,
}

enum WorkerMsg {
    Status(String),
    Done(std::result::Result<(), String>),
}

pub(super) struct Missing {
    pub(super) window: Option<Arc<Window>>,
    pub(super) renderer: Option<Renderer>,
    gui: UiResources,
    screen: NoResources,
    /// The pointer in physical pixels.
    pointer: (f64, f64),
    api: horizon_client::graphics::GraphicsApi,
    pub(super) error: Option<Box<dyn std::error::Error>>,
    pub(super) suspended: bool,
    /// Where the files were looked for (`Documents/resources`).
    pub(super) looked_in: std::path::PathBuf,
    /// True once `horizon-resources.json` is ready and `App` should enter `Loading`.
    pub(super) ready: bool,
    worker: Option<mpsc::Receiver<WorkerMsg>>,
    clipboard: SystemClipboard,
    /// Pending launch data carried so `App::Missing` can transition into `App::Loading`
    /// without starting a second `EventLoop` (iOS runs one loop for the app's life).
    pub(super) launch: Option<MissingLaunch>,
}

pub(super) struct MissingLaunch {
    pub(super) options: Options,
    pub(super) started: Instant,
}

impl Missing {
    pub(super) fn new(
        looked_in: &std::path::Path,
        settings: &Settings,
        launch: Option<MissingLaunch>,
    ) -> Result<Self> {
        let mut missing = Self {
            window: None,
            renderer: None,
            gui: UiResources {
                atlas: HudAtlas::build(looked_in)?,
                panorama: Arc::new(horizon_client::gfx::panorama::Faces::colour([0; 4])),
            },
            screen: if super::touch::TOUCH_CONTROLS {
                // Horizon's own strings, which need no prepared files.
                horizon_client::lang::set(horizon_client::lang::Language::load(
                    &[],
                    &settings.language,
                ));
                NoResources::mobile(looked_in)
            } else {
                NoResources::new(looked_in)
            },
            pointer: (0.0, 0.0),
            api: settings.horizon.api,
            error: None,
            suspended: false,
            looked_in: looked_in.to_path_buf(),
            ready: false,
            worker: None,
            clipboard: SystemClipboard::default(),
            launch,
        };
        if super::touch::TOUCH_CONTROLS || std::env::var_os("HORIZON_RESOURCES_URL").is_some() {
            missing.try_auto_start();
        }
        Ok(missing)
    }

    fn try_auto_start(&mut self) {
        if has_local_zip(&self.looked_in) {
            self.start_worker(None);
        } else if let Some(source) = load_source(&self.looked_in) {
            self.start_worker(Some(source));
        }
    }

    fn start_worker(&mut self, source: Option<ResourcesSource>) {
        if self.worker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let root = self.looked_in.clone();
        self.worker = Some(rx);
        self.screen
            .set_status("Preparing Horizon game files...", true);
        std::thread::Builder::new()
            .name("resources-fetch".into())
            .spawn(move || {
                let result = run_prepare_worker(&root, source, &tx);
                let _ = tx.send(WorkerMsg::Done(result));
            })
            .ok();
    }

    fn poll_worker(&mut self) {
        let Some(rx) = &self.worker else {
            return;
        };
        let mut finished = None;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                WorkerMsg::Status(text) => {
                    self.screen.set_status(text, true);
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                WorkerMsg::Done(res) => {
                    finished = Some(res);
                }
            }
        }
        if let Some(res) = finished {
            self.worker = None;
            match res {
                Ok(()) if super::missing_resources(&self.looked_in).is_none() => {
                    self.ready = true;
                    self.screen.found();
                }
                Ok(()) => {
                    self.screen.set_status(
                        "Archive finished, but horizon-resources.json was not found inside.",
                        false,
                    );
                }
                Err(err) => {
                    log::warn!("Horizon: preparing game files failed: {err}");
                    self.screen
                        .set_status(format!("Could not prepare game files: {err}"), false);
                }
            }
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
}

/// Shows the standalone missing-resources screen (used on desktop or without launch handoff).
#[allow(dead_code)]
pub(super) fn show(looked_in: &std::path::Path, settings: &Settings) -> Result<()> {
    let mut app = Missing::new(looked_in, settings, None)?;
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

impl Missing {
    fn size(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    /// `f` over a Ui of the window's size, the cursor where the pointer is.
    fn with_ui<R>(
        &self,
        batch: &mut HudBatch,
        f: impl FnOnce(&mut horizon_client::ui_theme::Ui) -> R,
    ) -> R {
        let cursor = (
            self.pointer.0 as f32 / batch.scale,
            self.pointer.1 as f32 / batch.scale,
        );
        let mut ui = horizon_client::ui_theme::Ui::new(&self.gui.atlas, batch, cursor);
        let result = f(&mut ui);
        ui.finish();
        result
    }

    fn draw(&mut self) {
        if self.suspended {
            return;
        }
        super::follow_window_size(self.window.as_deref(), self.renderer.as_mut());
        let mut batch = HudBatch::new(self.size());
        self.with_ui(&mut batch, |ui| self.screen.draw(ui));
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        match renderer.render(&loading_frame(&batch)) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => log::warn!("Horizon: frame failed: {e}"),
        }
        // The frame was not shown (the first one often isn't): the glyphs it
        // rasterized never reached the atlas, so draw them again next frame.
        horizon_client::ui_theme::reset_atlas();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn click(&mut self, event_loop: &ActiveEventLoop) {
        let mut batch = HudBatch::new(self.size());
        match self.with_ui(&mut batch, |ui| self.screen.click(ui)) {
            Some(Action::Download) => packs::open_uri(DOWNLOAD_URL),
            Some(Action::Quit) => event_loop.exit(),
            Some(Action::Check) => {
                if super::missing_resources(&self.looked_in).is_none() {
                    self.ready = true;
                    self.screen.found();
                } else if has_local_zip(&self.looked_in) {
                    self.start_worker(None);
                } else if let Some(source) = load_source(&self.looked_in) {
                    self.start_worker(Some(source));
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            Some(Action::PasteSource) => {
                let raw = self.clipboard.get();
                match parse_source(&raw) {
                    Some(source) => {
                        save_source(&self.looked_in, &source);
                        self.start_worker(Some(source));
                    }
                    None => {
                        self.screen.set_status(
                            "Clipboard does not contain a horizon-resources.zip URL or owner/repo config.",
                            false,
                        );
                    }
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            None => {}
        }
    }
}

impl ApplicationHandler for Missing {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.suspended = false;
        if let Some(renderer) = &mut self.renderer {
            renderer.set_app_suspended(false);
        }
        if self.window.is_some() {
            if super::missing_resources(&self.looked_in).is_none() {
                self.ready = true;
            } else if self.worker.is_none() && has_local_zip(&self.looked_in) {
                self.start_worker(None);
            }
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Horizon")
            .with_window_icon(horizon_client::window::icon());
        let attributes = super::window_size(attributes, [1040.0, 700.0]);
        let made = event_loop
            .create_window(attributes)
            .map_err(Into::into)
            .and_then(|window| {
                let window = Arc::new(window);
                let renderer = loading_renderer(
                    window.clone(),
                    false,
                    Some(&self.gui.atlas),
                    Some(&self.gui.panorama),
                    None,
                    self.api,
                )?;
                Ok((window, renderer))
            });
        match made {
            Ok((window, renderer)) => {
                window.request_redraw();
                self.window = Some(window);
                self.renderer = Some(renderer);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone().filter(|w| w.id() == id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
                window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.draw(),
            // iOS sends touches and no mouse: the first finger is the mouse.
            WindowEvent::Touch(touch) if super::touch::TOUCH_CONTROLS => {
                thread_local! {
                    static TOUCH: std::cell::RefCell<horizon_client_input::touch::TouchMouse> =
                        Default::default();
                }
                for event in TOUCH.with_borrow_mut(|t| t.translate(WindowEvent::Touch(touch))) {
                    self.window_event(event_loop, id, event);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x, position.y);
                window.request_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.click(event_loop),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape) =>
            {
                event_loop.exit()
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if horizon_threads::stop_requests() > 0 {
            event_loop.exit();
            return;
        }
        self.poll_worker();
        if self.ready && self.launch.is_none() {
            // Standalone desktop mode without handoff: stay on "found" screen until closed.
        }
        if self.suspended {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        // Wake now and then for worker progress and Ctrl+C in the console.
        let wait_ms = if self.worker.is_some() { 100 } else { 250 };
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(wait_ms),
        ));
        // iOS may show the window after its first frames were presented, and
        // sends no event that would draw it again: draw at each wake there.
        if super::touch::TOUCH_CONTROLS
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.suspended = true;
        if let Some(renderer) = &mut self.renderer {
            renderer.set_app_suspended(true);
        }
        horizon_threads::purge_allocator();
    }

    fn memory_warning(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(renderer) = &mut self.renderer {
            renderer.trim_memory();
        }
        horizon_threads::purge_allocator();
    }
}

fn doc_root(resources_root: &std::path::Path) -> std::path::PathBuf {
    resources_root
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn local_zips(resources_root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let base = doc_root(resources_root);
    let mut found = Vec::new();
    let direct = base.join("horizon-resources.zip");
    if direct.is_file() {
        found.push(direct);
    }
    if let Ok(entries) = std::fs::read_dir(base.join("Inbox")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                found.push(path);
            }
        }
    }
    found
}

fn has_local_zip(resources_root: &std::path::Path) -> bool {
    !local_zips(resources_root).is_empty()
}

fn load_source(resources_root: &std::path::Path) -> Option<ResourcesSource> {
    if let Ok(env_url) = std::env::var("HORIZON_RESOURCES_URL")
        && let Some(src) = parse_source(&env_url)
    {
        return Some(src);
    }
    let base = doc_root(resources_root);
    for file in ["resources-source.json", "resources-url.txt"] {
        if let Ok(text) = std::fs::read_to_string(base.join(file))
            && let Some(src) = parse_source(&text)
        {
            return Some(src);
        }
    }
    None
}

fn save_source(resources_root: &std::path::Path, source: &ResourcesSource) {
    let base = doc_root(resources_root);
    let _ = std::fs::create_dir_all(&base);
    if let Ok(json) = serde_json::to_string_pretty(source) {
        let _ = std::fs::write(base.join("resources-source.json"), json);
    }
}

fn parse_source(raw: &str) -> Option<ResourcesSource> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(src) = serde_json::from_str::<ResourcesSource>(trimmed)
        && (src.url.as_deref().is_some_and(is_http_url)
            || src.repo.as_deref().is_some_and(is_repo_slug))
    {
        return Some(src);
    }
    if is_http_url(trimmed) {
        return Some(ResourcesSource {
            url: Some(trimmed.to_owned()),
            repo: None,
            token: None,
        });
    }
    let mut parts = trimmed.split_whitespace();
    let first = parts.next()?;
    if is_repo_slug(first) {
        let token = parts.next().map(str::to_owned);
        return Some(ResourcesSource {
            url: None,
            repo: Some(first.to_owned()),
            token,
        });
    }
    None
}

fn is_http_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

fn is_repo_slug(s: &str) -> bool {
    let Some((owner, repo)) = s.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !repo.is_empty()
        && !repo.contains('/')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn run_prepare_worker(
    resources_root: &std::path::Path,
    source: Option<ResourcesSource>,
    tx: &mpsc::Sender<WorkerMsg>,
) -> std::result::Result<(), String> {
    for zip_path in local_zips(resources_root) {
        let _ = tx.send(WorkerMsg::Status(format!(
            "Extracting {}...",
            zip_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("archive")
        )));
        if extract_resources_zip(&zip_path, resources_root, tx).is_ok() {
            let _ = std::fs::remove_file(&zip_path);
            return Ok(());
        }
    }
    let Some(source) = source else {
        return Err("no horizon-resources.zip found".into());
    };
    let base = doc_root(resources_root);
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let archive_part = base.join("horizon-resources.zip.part");
    let _ = std::fs::remove_file(&archive_part);
    download_from_source(&source, &archive_part, tx)?;
    let _ = tx.send(WorkerMsg::Status("Extracting game files...".into()));
    let extracted = extract_resources_zip(&archive_part, resources_root, tx);
    let _ = std::fs::remove_file(&archive_part);
    extracted
}

fn download_from_source(
    source: &ResourcesSource,
    dest: &std::path::Path,
    tx: &mpsc::Sender<WorkerMsg>,
) -> std::result::Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(120))
        .build();
    let token = source.token.as_deref().filter(|t| !t.trim().is_empty());
    let (download_url, accept) = if let Some(url) = &source.url {
        (url.clone(), "*/*")
    } else if let Some(repo) = &source.repo {
        let _ = tx.send(WorkerMsg::Status(format!("Checking {repo} releases...")));
        let api_url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
        let mut req = agent
            .get(&api_url)
            .set("User-Agent", "horizon-ios")
            .set("Accept", "application/vnd.github+json");
        if let Some(tok) = token {
            req = req.set("Authorization", &format!("Bearer {tok}"));
        }
        // FIX: ureq 2.x — use into_json() (the `json` feature) instead of
        // ureq 3.x's body_mut().read_json().
        let body: serde_json::Value = req
            .call()
            .map_err(|e| format!("GitHub API error: {e}"))?
            .into_json()
            .map_err(|e| format!("GitHub JSON parse error: {e}"))?;
        let releases = body.as_array().ok_or("No releases found in repository")?;
        let asset = releases
            .iter()
            .filter_map(|r| r.get("assets")?.as_array())
            .flatten()
            .find(|a| {
                a.get("name")
                    .and_then(|n| n.as_str())
                    .is_some_and(|n| n.ends_with(".zip"))
            })
            .ok_or("No .zip release found yet; wait for Prepare game files to finish.")?;
        if token.is_some() {
            let api_asset = asset
                .get("url")
                .and_then(|u| u.as_str())
                .ok_or("Release asset has no API url")?;
            (api_asset.to_owned(), "application/octet-stream")
        } else {
            let browser_url = asset
                .get("browser_download_url")
                .and_then(|u| u.as_str())
                .ok_or("Release asset has no download url")?;
            (browser_url.to_owned(), "*/*")
        }
    } else {
        return Err("missing download URL or repository".into());
    };

    let mut req = agent
        .get(&download_url)
        .set("User-Agent", "horizon-ios")
        .set("Accept", accept);
    if let Some(tok) = token
        && download_url.starts_with("https://api.github.com/")
    {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }
    let response = req.call().map_err(|e| format!("Download failed: {e}"))?;
    let total = response
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let mut reader = response.into_reader();
    let mut out = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report = Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        downloaded += n as u64;
        if downloaded > 2 * 1024 * 1024 * 1024 {
            return Err("archive exceeds 2 GiB safety limit".into());
        }
        if last_report.elapsed() >= Duration::from_millis(250) {
            last_report = Instant::now();
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let msg = match total {
                Some(t) if t > 0 => format!(
                    "Downloading game files... {:.0}% ({mb:.1} / {:.1} MiB)",
                    (downloaded as f64 / t as f64) * 100.0,
                    t as f64 / (1024.0 * 1024.0)
                ),
                _ => format!("Downloading game files... {mb:.1} MiB"),
            };
            let _ = tx.send(WorkerMsg::Status(msg));
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn extract_resources_zip(
    zip_path: &std::path::Path,
    resources_root: &std::path::Path,
    tx: &mpsc::Sender<WorkerMsg>,
) -> std::result::Result<(), String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Not a valid zip: {e}"))?;
    let mut strip_prefix: Option<&str> = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if let Some(name) = entry.enclosed_name() {
            if name == std::path::Path::new("horizon-resources.json") {
                strip_prefix = Some("");
                break;
            }
            if name == std::path::Path::new("resources/horizon-resources.json") {
                strip_prefix = Some("resources");
                break;
            }
        }
    }
    let prefix = strip_prefix.ok_or("zip does not contain horizon-resources.json")?;
    let staging = resources_root.with_extension("part");
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let total = archive.len().max(1);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let rel = if prefix.is_empty() {
            enclosed
        } else if let Ok(stripped) = enclosed.strip_prefix(prefix) {
            stripped.to_path_buf()
        } else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dest = staging.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
        if i % 250 == 0 {
            let pct = (i * 100) / total;
            let _ = tx.send(WorkerMsg::Status(format!(
                "Extracting game files... {pct}%"
            )));
        }
    }

    if resources_root.exists() {
        std::fs::remove_dir_all(resources_root).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&staging, resources_root).map_err(|e| e.to_string())?;
    Ok(())
}
