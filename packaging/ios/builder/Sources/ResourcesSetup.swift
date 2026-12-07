import Foundation
import SwiftUI
import UIKit

/// Automates creating/triggering the user's private `prepare-game-files` GitHub repository
/// and downloading + unpacking `horizon-resources.zip` into `Documents/resources/`.
@MainActor
final class ResourcesPreparer: ObservableObject {
    @Published var repoInput: String {
        didSet { UserDefaults.standard.set(repoInput, forKey: "resourcesRepo") }
    }
    @Published var preparedRepo: String {
        didSet { UserDefaults.standard.set(preparedRepo, forKey: "resourcesPreparedRepo") }
    }
    @Published var ownsJava = false
    @Published var busy = false
    @Published var status: String?
    @Published var progress: Double?
    @Published var error: String?
    @Published var copiedConfig = false

    init() {
        let d = UserDefaults.standard
        repoInput = d.string(forKey: "resourcesRepo") ?? "horizon-resources"
        preparedRepo = d.string(forKey: "resourcesPreparedRepo") ?? ""
    }

    var savedZipURL: URL? {
        let url = Library.documents.appendingPathComponent("horizon-resources.zip")
        return FileManager.default.fileExists(atPath: url.path) ? url : nil
    }

    func startPrepare(token: String, horizonRepo: String, library: Library) async {
        let tok = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !tok.isEmpty else {
            error = "Add your GitHub token in Settings first."
            return
        }
        guard ownsJava else {
            error = "Tick that you own Minecraft: Java Edition."
            return
        }
        busy = true
        error = nil
        progress = nil
        defer { busy = false }
        do {
            let (fullRepo, branch) = try await ensurePrivateRepo(token: tok)
            preparedRepo = fullRepo
            status = "Uploading prepare-game-files.yml to \(fullRepo)…"
            try await pushWorkflow(repo: fullRepo, branch: branch, horizonRepo: horizonRepo, token: tok)
            status = "Starting GitHub workflow…"
            let gh = GitHub(repo: fullRepo, token: tok)
            try await gh.data("/actions/workflows/prepare-game-files.yml/dispatches", method: "POST", json: [
                "ref": branch,
                "inputs": [
                    "i_own_java_edition": "true",
                    "horizon_repo": horizonRepo,
                    "horizon_ref": Store.branch,
                ],
            ])
            status = "GitHub is preparing horizon-resources.zip (~15-20 min). Waiting…"
            try await pollAndDownload(repo: fullRepo, token: tok, library: library)
        } catch {
            self.error = error.localizedDescription
        }
    }

    func checkAndDownload(token: String, library: Library) async {
        let tok = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !tok.isEmpty else {
            error = "Add your GitHub token in Settings first."
            return
        }
        busy = true
        error = nil
        progress = nil
        defer { busy = false }
        do {
            let fullRepo = try await resolveRepoName(token: tok)
            preparedRepo = fullRepo
            try await downloadLatestRelease(repo: fullRepo, token: tok, library: library)
        } catch {
            self.error = error.localizedDescription
        }
    }

    func copyConfigForHorizon(token: String) {
        let tok = token.trimmingCharacters(in: .whitespacesAndNewlines)
        let repo = preparedRepo.isEmpty ? repoInput : preparedRepo
        var obj: [String: String] = ["repo": repo]
        if !tok.isEmpty { obj["token"] = tok }
        if let data = try? JSONSerialization.data(withJSONObject: obj),
           let text = String(data: data, encoding: .utf8) {
            UIPasteboard.general.string = text
            copiedConfig = true
        }
    }

    private func resolveRepoName(token: String) async throws -> String {
        let trimmed = repoInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw GitHubError(code: 0, message: "Enter a private repository name.", repo: "")
        }
        if trimmed.contains("/") { return trimmed }
        let userData = try await GitHub(repo: "", token: token).call("https://api.github.com/user")
        let user = (try? JSONSerialization.jsonObject(with: userData)) as? [String: Any]
        guard let login = user?["login"] as? String, !login.isEmpty else {
            throw GitHubError(code: 0, message: "Couldn't read your GitHub username from the token.", repo: "")
        }
        return "\(login)/\(trimmed)"
    }

    private func ensurePrivateRepo(token: String) async throws -> (String, String) {
        let fullRepo = try await resolveRepoName(token: token)
        let parts = fullRepo.split(separator: "/").map(String.init)
        guard parts.count == 2 else {
            throw GitHubError(code: 0, message: "Invalid repository name: \(fullRepo)", repo: fullRepo)
        }
        let gh = GitHub(repo: fullRepo, token: token)
        status = "Checking private repository \(fullRepo)…"
        do {
            let info = try await gh.object("")
            if (info["private"] as? Bool) != true {
                throw GitHubError(code: 0, message: "\(fullRepo) is public. Choose a private repository so Mojang's files are never shared.", repo: fullRepo)
            }
            let branch = (info["default_branch"] as? String) ?? "main"
            return (fullRepo, branch)
        } catch let e as GitHubError where e.code == 404 {
            status = "Creating private repository \(fullRepo)…"
            let created = try await gh.call("https://api.github.com/user/repos", method: "POST", json: [
                "name": parts[1],
                "private": true,
                "auto_init": true,
                "description": "Private Horizon prepared game files",
            ])
            let obj = (try? JSONSerialization.jsonObject(with: created)) as? [String: Any]
            let branch = (obj?["default_branch"] as? String) ?? "main"
            try? await Task.sleep(nanoseconds: 2_000_000_000)
            return (fullRepo, branch)
        }
    }

    private func pushWorkflow(repo: String, branch: String, horizonRepo: String, token: String) async throws {
        let gh = GitHub(repo: repo, token: token)
        let path = "/contents/.github/workflows/prepare-game-files.yml"
        var sha: String?
        if let existing = try? await gh.object(path) {
            sha = existing["sha"] as? String
        }
        let yml = Self.workflowYAML(horizonRepo: horizonRepo)
        var payload: [String: Any] = [
            "message": "Add Prepare game files workflow",
            "content": Data(yml.utf8).base64EncodedString(),
            "branch": branch,
        ]
        if let sha { payload["sha"] = sha }
        try await gh.data(path, method: "PUT", json: payload)
        try? await Task.sleep(nanoseconds: 1_500_000_000)
    }

    private func pollAndDownload(repo: String, token: String, library: Library) async throws {
        let gh = GitHub(repo: repo, token: token)
        for _ in 0..<180 {
            try Task.checkCancellation()
            if let list: RunList = try? await gh.get("/actions/workflows/prepare-game-files.yml/runs?per_page=3"),
               let run = list.workflowRuns.first {
                switch run.state {
                case .running:
                    status = "Preparing horizon-resources.zip on GitHub (run #\(run.runNumber))…"
                case .success:
                    try await downloadLatestRelease(repo: repo, token: token, library: library)
                    return
                case .failed:
                    throw GitHubError(code: 0, message: "Prepare workflow failed on GitHub. Check \(repo) → Actions.", repo: repo)
                case .cancelled:
                    throw GitHubError(code: 0, message: "Prepare workflow was cancelled.", repo: repo)
                }
            }
            try await Task.sleep(nanoseconds: 10_000_000_000)
        }
        throw GitHubError(code: 0, message: "Timed out waiting for GitHub. Tap Check & Download later.", repo: repo)
    }

    private func downloadLatestRelease(repo: String, token: String, library: Library) async throws {
        let gh = GitHub(repo: repo, token: token)
        status = "Checking releases in \(repo)…"
        let data = try await gh.data("/releases?per_page=10")
        let releases = (try JSONSerialization.jsonObject(with: data)) as? [[String: Any]] ?? []
        let asset = releases
            .compactMap { $0["assets"] as? [[String: Any]] }
            .flatMap { $0 }
            .first { ($0["name"] as? String)?.hasSuffix(".zip") == true }
        guard let asset, let urlStr = asset["url"] as? String, let url = URL(string: urlStr) else {
            throw GitHubError(code: 0, message: "No horizon-resources.zip release found in \(repo) yet.", repo: repo)
        }
        status = "Downloading horizon-resources.zip…"
        progress = 0
        let file = try await Downloader.download(url, token: token, accept: "application/octet-stream") { [weak self] frac in
            Task { @MainActor in self?.progress = frac * 0.9 }
        }
        status = "Unpacking resources…"
        progress = 0.95
        _ = try await library.installResources(from: file, keepCopy: true)
        progress = 1
        status = "Game files are ready!"
    }

    private static func workflowYAML(horizonRepo: String) -> String {
        """
        name: Prepare game files

        on:
          workflow_dispatch:
            inputs:
              i_own_java_edition:
                description: "I own Minecraft: Java Edition, and this repository is private"
                type: boolean
                required: true
              horizon_repo:
                description: "The Horizon fork to prepare with"
                default: \(horizonRepo)
              horizon_ref:
                description: "Its branch"
                default: ios-build

        permissions:
          contents: write

        jobs:
          prepare:
            runs-on: ubuntu-24.04
            timeout-minutes: 90
            steps:
              - name: Check
                env:
                  OWNS: ${{ inputs.i_own_java_edition }}
                  PRIVATE: ${{ github.event.repository.private }}
                run: |
                  [ "$OWNS" = true ] || { echo "Tick 'I own Minecraft: Java Edition' to run this."; exit 1; }
                  [ "$PRIVATE" = true ] || { echo "This repository is public: make it private first, or Mojang's files would be shared."; exit 1; }
              - uses: actions/checkout@v4
                with:
                  repository: ${{ inputs.horizon_repo }}
                  ref: ${{ inputs.horizon_ref }}
                  path: horizon
                  persist-credentials: false
              - uses: actions/setup-java@v4
                with:
                  distribution: temurin
                  java-version: "25"
              - uses: dtolnay/rust-toolchain@stable
              - uses: Swatinem/rust-cache@v2
                with:
                  workspaces: horizon
              - name: Build horizon-prepare
                working-directory: horizon
                run: cargo build --release --locked -p horizon-prepare
              - name: Download Minecraft from Mojang
                run: python3 horizon/packaging/ios/prepare/fetch_minecraft.py horizon "$RUNNER_TEMP/minecraft"
              - name: Prepare
                run: |
                  mc=$RUNNER_TEMP/minecraft
                  horizon/target/release/horizon-prepare --prepare --complete \\
                    --root horizon \\
                    --version-json "$mc/version.json" --client-jar "$mc/client.jar" \\
                    --libraries-dir "$mc/libraries" --assets-dir "$mc/assets" \\
                    --server-jar "$mc/server.jar" --java-home "$JAVA_HOME" \\
                    --output "$RUNNER_TEMP/out/resources"
              - name: Zip
                run: |
                  cd "$RUNNER_TEMP/out"
                  zip -qr "$RUNNER_TEMP/horizon-resources.zip" resources
              - name: Publish (in this private repository)
                env:
                  GH_TOKEN: ${{ github.token }}
                run: |
                  tag=files-$GITHUB_RUN_NUMBER
                  gh release create "$tag" "$RUNNER_TEMP/horizon-resources.zip" --repo "$GITHUB_REPOSITORY" \\
                    --title "Horizon game files (run $GITHUB_RUN_NUMBER)" \\
                    --notes "horizon-resources.zip"
        """
    }
}

struct AutoPrepareSheet: View {
    @EnvironmentObject var store: Store
    @EnvironmentObject var library: Library
    @StateObject private var preparer = ResourcesPreparer()
    @Environment(\.dismiss) private var dismiss
    @State private var shareZip: SharedIPA?

    var body: some View {
        ZStack {
            SceneBackground()
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    HStack {
                        Text("Game Files").font(.display(32)).foregroundStyle(Theme.ink(1))
                        Spacer()
                        Button { dismiss() } label: {
                            HIcon(name: "cancel-01", size: 18).foregroundStyle(Theme.ink(0.9))
                                .padding(11).glass(Theme.Radius.row)
                        }
                        .buttonStyle(.plain)
                    }
                    Plate("Private GitHub repository") {
                        FieldBox {
                            TextField("", text: $preparer.repoInput, prompt: Text("horizon-resources").foregroundColor(Theme.ink(0.4)))
                                .font(.mono(15))
                                .foregroundStyle(Theme.ink(1))
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                        }
                        Toggle(isOn: $preparer.ownsJava) {
                            Text("I own Minecraft: Java Edition")
                                .font(.geist(14, .medium))
                                .foregroundStyle(Theme.ink(0.9))
                        }
                        .tint(Theme.accent)
                        Text("Creates or uses a private repository on your GitHub account (using your token from Settings), runs prepare-game-files.yml (~15-20 min once), then downloads and extracts horizon-resources.zip automatically. If creating a new repo gives a permission error, create an empty private repo on GitHub first.")
                            .font(.geist(12))
                            .foregroundStyle(Theme.ink(0.6))
                    }
                    if let status = preparer.status {
                        Plate("Progress") {
                            Text(status).font(.geist(14)).foregroundStyle(Theme.ink(0.9))
                            if let fraction = preparer.progress {
                                ProgressBar(value: fraction)
                            }
                        }
                    }
                    if let error = preparer.error {
                        ErrorPlate(message: error) { preparer.error = nil }
                    }
                    VStack(spacing: 8) {
                        Button {
                            Task { await preparer.startPrepare(token: store.token, horizonRepo: store.effectiveRepo, library: library) }
                        } label: {
                            HStack(spacing: 8) {
                                if preparer.busy { ProgressView().tint(Color.white) }
                                Text(preparer.busy ? "Working…" : "Create & Prepare on GitHub")
                            }
                            .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(AccentButton(height: 48))
                        .disabled(preparer.busy)

                        Button {
                            Task { await preparer.checkAndDownload(token: store.token, library: library) }
                        } label: {
                            Text("Check & Download existing release")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(QuietButton())
                        .disabled(preparer.busy)
                    }
                    if !preparer.preparedRepo.isEmpty || preparer.savedZipURL != nil {
                        Plate("For standalone Horizon app") {
                            Text("If you installed Horizon directly via TrollStore or SideStore, copy the auto-download config and tap Download from Clipboard inside Horizon, or share horizon-resources.zip directly to Horizon.")
                                .font(.geist(12))
                                .foregroundStyle(Theme.ink(0.68))
                            HStack(spacing: 8) {
                                Button {
                                    preparer.copyConfigForHorizon(token: store.token)
                                } label: {
                                    HStack(spacing: 6) {
                                        HIcon(name: preparer.copiedConfig ? "tick-02" : "copy-01", size: 16)
                                        Text(preparer.copiedConfig ? "Copied config" : "Copy config")
                                    }
                                    .frame(maxWidth: .infinity)
                                }
                                .buttonStyle(QuietButton(tint: preparer.copiedConfig ? Theme.live : Theme.ink(0.9)))
                                if let zip = preparer.savedZipURL {
                                    Button {
                                        shareZip = SharedIPA(url: zip)
                                    } label: {
                                        HStack(spacing: 6) {
                                            HIcon(name: "upload-04", size: 16)
                                            Text("Send .zip")
                                        }
                                        .frame(maxWidth: .infinity)
                                    }
                                    .buttonStyle(QuietButton())
                                }
                            }
                        }
                    }
                }
                .padding(16)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .preferredColorScheme(.dark)
        .sheet(item: $shareZip) { item in
            ShareSheet(items: [item.url])
        }
    }
}
