import SwiftUI
import UIKit

struct SharedIPA: Identifiable {
    let url: URL
    var id: URL { url }
}

/// Presents the native iOS share sheet for a downloaded `.ipa` file so the user
/// can send it directly to TrollStore, SideStore, or Files.
struct ShareSheet: UIViewControllerRepresentable {
    let items: [Any]

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: items, applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

/// Shared menu items for installing an `.ipa` via TrollStore, SideStore, LiveContainer, AltStore,
/// Safari, local `.ipa` download, or copying its link.
struct SideloadMenuItems: View {
    @EnvironmentObject var library: Library
    @Environment(\.openURL) private var openURL
    let ipaURL: String
    let fileName: String
    let onOpenFailed: (String) -> Void
    let onDownloaded: (URL) -> Void
    let onDownloadError: (String) -> Void
    let onCopy: () -> Void

    var body: some View {
        ForEach(Sideload.links(ipaURL)) { link in
            Button {
                openURL(link.url) { opened in
                    if !opened { onOpenFailed(link.name) }
                }
            } label: {
                Label(
                    link.installed ? "\(link.label) (Installed)" : link.label,
                    systemImage: link.scheme == "apple-magnifier" ? "wand.and.stars" : "arrow.down.app"
                )
            }
        }
        Divider()
        Button {
            Task {
                do {
                    let file = try await library.downloadIPA(urlString: ipaURL, fileName: fileName)
                    onDownloaded(file)
                } catch {
                    onDownloadError(error.localizedDescription)
                }
            }
        } label: {
            Label("Download .ipa & Share", systemImage: "square.and.arrow.down")
        }
        if let url = URL(string: ipaURL) {
            Link(destination: url) {
                Label("Download in Safari", systemImage: "safari")
            }
        }
        Button(action: onCopy) {
            Label("Copy .ipa link", systemImage: "doc.on.doc")
        }
    }
}

/// Full-width installer bar used in `BuildsView` with 1-tap TrollStore & SideStore buttons.
struct SideloadBar: View {
    @EnvironmentObject var library: Library
    @Environment(\.openURL) private var openURL
    let ipaURL: String
    let fileName: String
    let subtitle: String
    @State private var copied = false
    @State private var failedApp: String?
    @State private var sharedIPA: SharedIPA?
    @State private var downloadError: String?

    var body: some View {
        let links = Sideload.links(ipaURL)
        let troll = links.first { $0.scheme == "apple-magnifier" }
        let side = links.first { $0.scheme == "sidestore" }

        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                if let troll {
                    installerButton(troll, primary: troll.installed || !(side?.installed ?? false))
                }
                if let side {
                    installerButton(side, primary: side.installed && !(troll?.installed ?? false))
                }
                Menu {
                    SideloadMenuItems(
                        ipaURL: ipaURL,
                        fileName: fileName,
                        onOpenFailed: { failedApp = $0 },
                        onDownloaded: { sharedIPA = SharedIPA(url: $0) },
                        onDownloadError: { downloadError = $0 },
                        onCopy: copyLink
                    )
                } label: {
                    HIcon(name: "more-horizontal", size: 18)
                        .frame(width: 44, height: 44)
                }
                .foregroundStyle(Theme.ink(0.9))
                .background(RoundedRectangle(cornerRadius: Theme.Radius.large, style: .continuous).fill(Theme.fill(0.08)))
                Button(action: copyLink) {
                    HIcon(name: copied ? "tick-02" : "copy-01", size: 18)
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .foregroundStyle(copied ? Theme.live : Theme.ink(0.9))
                .background(RoundedRectangle(cornerRadius: Theme.Radius.large, style: .continuous).fill(Theme.fill(0.08)))
            }
            if let fraction = library.ipaProgress[ipaURL] {
                ProgressBar(value: fraction)
                Text("Downloading .ipa (\(Int(fraction * 100))%)…")
                    .font(.mono(11))
                    .foregroundStyle(Theme.ink(0.65))
            }
            if let downloadError {
                Text(downloadError)
                    .font(.geist(12))
                    .foregroundStyle(Theme.warn)
            }
            Text(subtitle)
                .font(.geist(12))
                .foregroundStyle(Theme.ink(0.55))
        }
        .sheet(item: $sharedIPA) { item in
            ShareSheet(items: [item.url])
        }
        .alert("Couldn't open \(failedApp ?? "installer")", isPresented: Binding(
            get: { failedApp != nil },
            set: { if !$0 { failedApp = nil } }
        )) {
            Button("Download .ipa & Share") {
                Task {
                    do {
                        let file = try await library.downloadIPA(urlString: ipaURL, fileName: fileName)
                        sharedIPA = SharedIPA(url: file)
                    } catch {
                        downloadError = error.localizedDescription
                    }
                }
            }
            Button("OK", role: .cancel) {}
        } message: {
            Text("\(failedApp ?? "This app") isn't installed or didn't accept the link. You can download the .ipa file here and share it directly to TrollStore or SideStore.")
        }
    }

    private func installerButton(_ link: Sideload, primary: Bool) -> some View {
        Button {
            openURL(link.url) { opened in
                if !opened { failedApp = link.name }
            }
        } label: {
            HStack(spacing: 6) {
                HIcon(name: "download-04", size: 16)
                Text(link.name)
                    .lineLimit(1)
            }
            .font(.geist(14, .semibold))
            .foregroundStyle(primary ? Color.white : Theme.ink(0.92))
            .frame(maxWidth: .infinity)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: Theme.Radius.large, style: .continuous)
                    .fill(primary ? Theme.accent : Theme.fill(0.1))
            )
        }
        .buttonStyle(.plain)
    }

    private func copyLink() {
        UIPasteboard.general.string = ipaURL
        copied = true
    }
}

/// Compact 1-tap TrollStore / SideStore / More installer row for `PlayView` build cards.
struct SideloadCompactBar: View {
    @EnvironmentObject var library: Library
    @Environment(\.openURL) private var openURL
    let ipaURL: String
    let fileName: String
    @State private var failedApp: String?
    @State private var sharedIPA: SharedIPA?
    @State private var copied = false
    @State private var downloadError: String?

    var body: some View {
        let links = Sideload.links(ipaURL)
        let troll = links.first { $0.scheme == "apple-magnifier" }
        let side = links.first { $0.scheme == "sidestore" }

        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                if let troll {
                    pill(troll)
                }
                if let side {
                    pill(side)
                }
                Menu {
                    SideloadMenuItems(
                        ipaURL: ipaURL,
                        fileName: fileName,
                        onOpenFailed: { failedApp = $0 },
                        onDownloaded: { sharedIPA = SharedIPA(url: $0) },
                        onDownloadError: { downloadError = $0 },
                        onCopy: {
                            UIPasteboard.general.string = ipaURL
                            copied = true
                        }
                    )
                } label: {
                    HStack(spacing: 4) {
                        HIcon(name: copied ? "tick-02" : "more-horizontal", size: 15)
                        Text("More")
                    }
                    .font(.geist(12, .medium))
                    .foregroundStyle(copied ? Theme.live : Theme.ink(0.8))
                    .padding(.horizontal, 10)
                    .frame(height: 32)
                    .background(RoundedRectangle(cornerRadius: Theme.Radius.control, style: .continuous).fill(Theme.fill(0.08)))
                }
            }
            if let fraction = library.ipaProgress[ipaURL] {
                ProgressBar(value: fraction)
            }
            if let downloadError {
                Text(downloadError)
                    .font(.geist(12))
                    .foregroundStyle(Theme.warn)
            }
        }
        .sheet(item: $sharedIPA) { item in
            ShareSheet(items: [item.url])
        }
        .alert("Couldn't open \(failedApp ?? "installer")", isPresented: Binding(
            get: { failedApp != nil },
            set: { if !$0 { failedApp = nil } }
        )) {
            Button("Download .ipa & Share") {
                Task {
                    do {
                        let file = try await library.downloadIPA(urlString: ipaURL, fileName: fileName)
                        sharedIPA = SharedIPA(url: file)
                    } catch {
                        downloadError = error.localizedDescription
                    }
                }
            }
            Button("OK", role: .cancel) {}
        } message: {
            Text("\(failedApp ?? "This app") isn't installed or didn't accept the link. Download the .ipa file to share it manually.")
        }
    }

    private func pill(_ link: Sideload) -> some View {
        Button {
            openURL(link.url) { opened in
                if !opened { failedApp = link.name }
            }
        } label: {
            HStack(spacing: 5) {
                if link.installed {
                    Circle().fill(Theme.live).frame(width: 6, height: 6)
                }
                Text(link.name)
                    .lineLimit(1)
            }
            .font(.geist(12, .semibold))
            .foregroundStyle(Theme.ink(0.92))
            .padding(.horizontal, 10)
            .frame(height: 32)
            .background(
                RoundedRectangle(cornerRadius: Theme.Radius.control, style: .continuous)
                    .fill(Theme.fill(link.installed ? 0.14 : 0.08))
            )
        }
        .buttonStyle(.plain)
    }
}

/// Shows which sideloaders (TrollStore, SideStore, LiveContainer, AltStore) are detected on the device.
struct InstallerStatusPlate: View {
    @State private var detected: [String] = []

    var body: some View {
        Plate("Install with TrollStore or SideStore") {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Rectangle()
                    .fill(detected.isEmpty ? Theme.warn : Theme.live)
                    .frame(width: 6, height: 6)
                Text(detected.isEmpty
                     ? "No installer detected via URL scheme"
                     : "Detected: \(detected.joined(separator: ", "))")
                    .font(.geist(14, .semibold))
                    .foregroundStyle(Theme.ink(1))
            }
            Text("Tap TrollStore on any build to install Horizon permanently on your Home Screen without a .p12 certificate, or tap SideStore to install over Wi-Fi.")
                .font(.geist(13))
                .foregroundStyle(Theme.ink(0.72))
        }
        .onAppear { detected = Sideload.installedApps }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in
            detected = Sideload.installedApps
        }
    }
}
