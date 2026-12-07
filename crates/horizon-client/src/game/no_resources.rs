//! A game started without its prepared files (the game build run by hand, not
//! through the launcher): a window that says where to get the launcher
//! (`horizon_client::no_resources`) and quits when it is closed. No loader, no
//! crash report: nothing went wrong in the game.
use super::*;
use horizon_client::no_resources::{Action, DOWNLOAD_URL, NoResources};
use winit::event::MouseButton;

struct Missing {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gui: UiResources,
    screen: NoResources,
    /// The pointer in physical pixels.
    pointer: (f64, f64),
    api: horizon_client::graphics::GraphicsApi,
    error: Option<Box<dyn std::error::Error>>,
    suspended: bool,
    /// Where the files were looked for, to look again (iOS).
    looked_in: std::path::PathBuf,
}

/// Shows the screen until the player closes it.
pub(super) fn show(looked_in: &std::path::Path, settings: &Settings) -> Result<()> {
    let mut app = Missing {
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
    };
    horizon_client::hud::GUI_SCALE.store(settings.gui_scale, Ordering::Relaxed);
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
                let found = super::missing_resources(&self.looked_in).is_none();
                log::info!("Horizon: looked for the game files again: found {found}");
                if found {
                    // iOS runs one event loop for the app's life: the game starts
                    // on the next launch.
                    self.screen.found();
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
        if let Some(window) = &self.window {
            window.request_redraw();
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
        if self.suspended {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        // Wake now and then for Ctrl+C in the console; redraws come with events.
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(250),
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
