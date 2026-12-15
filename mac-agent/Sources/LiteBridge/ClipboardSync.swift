import AppKit
import LiteBridgeCore
import UniformTypeIdentifiers

/// Mirrors the Mac clipboard (text and images) to the hub and applies text, image, file and OTP frames from peers.
/// Files other than images do not travel by clipboard: the phone sends them with its share menu, and they land in
/// Downloads here.
/// `features` switches each kind off in both directions.
@MainActor
final class ClipboardSync {
    static let otpLifetime: TimeInterval = 60
    private static let excludedBundleIDs: Set<String> = [
        "com.1password.1password",
        "com.apple.Passwords",
        "com.bitwarden.desktop",
        "org.keepassxc.keepassxc",
    ]
    private static let privateMarkers: Set<NSPasteboard.PasteboardType> = [
        NSPasteboard.PasteboardType("org.nspasteboard.ConcealedType"),
        NSPasteboard.PasteboardType("org.nspasteboard.TransientType"),
    ]

    private var transfers: [UUID: Task<Void, Never>] = [:]
    var paused = false {
        didSet {
            lastChangeCount = pasteboard.changeCount
            if paused {
                for task in transfers.values { task.cancel() }
                transfers.removeAll()
            }
        }
    }
    var features = Features()
    private let pasteboard = NSPasteboard.general
    private let hub: HubClient
    private let notify: (_ title: String, _ body: String) -> Void
    private var lastChangeCount: Int
    private var lastSynced = LastSyncedClip()
    private var otpClearTimer: Timer?
    private var pollTimer: Timer?

    init(hub: HubClient, notify: @escaping (_ title: String, _ body: String) -> Void) {
        self.hub = hub
        self.notify = notify
        lastChangeCount = pasteboard.changeCount
    }

    func start() {
        FileTransfer.prune()
        pollTimer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.poll() }
        }
    }

    /// Some image sources announce the change a moment before their data is readable, and apps that write
    /// several representations do it in steps, so read once the pasteboard has settled.
    private func poll() {
        let changeCount = pasteboard.changeCount
        guard changeCount != lastChangeCount else { return }
        lastChangeCount = changeCount
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in
            MainActor.assumeIsolated { self?.capture(changeCount) }
        }
    }

    private func capture(_ changeCount: Int) {
        guard changeCount == pasteboard.changeCount, !paused, !isPrivate() else { return }

        let options: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
        if features.files, let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: options) as? [URL], !urls.isEmpty {
            // Of copied files only a single image goes, as an image.
            guard urls.count == 1, let url = urls.first, UTType(filenameExtension: url.pathExtension)?.conforms(to: .image) == true else { return }
            // Screenshot tools copy a file inside their own sandbox container, which macOS keeps other apps
            // from reading; the image data they put next to it is still readable.
            let png = currentImagePNG()
            sendFile {
                do {
                    return try FileTransfer.describe(url)
                } catch {
                    guard let png else { throw error }
                    return try FileTransfer.prepare(png: png)
                }
            }
        } else if features.files, let png = currentImagePNG() {
            sendFile { try FileTransfer.prepare(png: png) }
        } else if features.text, let text = pasteboard.string(forType: .string), !text.isEmpty, text.utf8.count <= maxTextBytes {
            let clip = ClipText(text: text)
            guard !lastSynced.isSame(clip.sha256), case .connected = hub.state else { return }
            lastSynced.note(clip.sha256)
            hub.send(encodeClipText(clip))
        }
    }

    private func isPrivate() -> Bool {
        if let bundleID = NSWorkspace.shared.frontmostApplication?.bundleIdentifier,
           Self.excludedBundleIDs.contains(bundleID) { return true }
        return !Set(pasteboard.types ?? []).isDisjoint(with: Self.privateMarkers)
    }

    private func currentImagePNG() -> Data? {
        let types = Set(pasteboard.types ?? [])
        if types.contains(.png) { return pasteboard.data(forType: .png) }
        guard types.contains(.tiff), let tiff = pasteboard.data(forType: .tiff) else { return nil }
        return NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
    }

    /// Zipping and hashing run off the main thread; the repeat check and the offer go back on it.
    private func sendFile(_ prepare: @escaping @Sendable () throws -> PreparedFile) {
        let transferID = UUID()
        transfers[transferID] = Task {
            defer { transfers[transferID] = nil }
            guard !paused, !Task.isCancelled else { return }
            do {
                let file = try await Task.detached(operation: prepare).value
                guard !paused, !Task.isCancelled, !lastSynced.isSame(file.sha256) else { return }
                lastSynced.note(file.sha256)
                let id = UUID().uuidString.lowercased()
                guard let request = hub.request(path: "v1/files/\(id)") else { return }
                try await FileTransfer.upload(file, as: id, request: request, session: hub.session)
                guard !paused, !Task.isCancelled else { return }
                let offer = FileOffer(id: id, sha256: file.sha256, filename: file.filename, mimeType: file.mimeType, size: file.size)
                hub.send(encodeFileOffer(offer))
            } catch {
                guard !Task.isCancelled else { return }
                lastSynced.forget()
                notify("Couldn’t send file", error.localizedDescription)
            }
        }
    }

    func apply(_ clip: ClipText, senderLabel: String) {
        guard !paused, features.text else { return }
        lastSynced.note(clip.sha256)
        pasteboard.clearContents()
        pasteboard.setString(clip.text, forType: .string)
        lastChangeCount = pasteboard.changeCount
        notify("Text copied from \(senderLabel)", "Clipboard updated")
    }

    func apply(_ offer: FileOffer, senderLabel: String) {
        guard !paused, features.files, let request = hub.request(path: "v1/files/\(offer.id)") else { return }
        let session = hub.session
        let transferID = UUID()
        transfers[transferID] = Task {
            defer { transfers[transferID] = nil }
            guard !paused, !Task.isCancelled else { return }
            do {
                let url = try await FileTransfer.download(offer, request: request, session: session)
                guard !paused, !Task.isCancelled else { return }
                if UTType(mimeType: offer.mimeType)?.conforms(to: .image) == true {
                    write(fileAt: url, mimeType: offer.mimeType, hash: offer.sha256)
                    notify("Image copied from \(senderLabel)", offer.safeFilename)
                } else {
                    let saved = try FileTransfer.saveToDownloads(url)
                    notify("File received from \(senderLabel)", "\(saved.lastPathComponent) · Downloads/LiteBridge")
                }
                Task.detached { FileTransfer.prune() }
            } catch {
                guard !Task.isCancelled else { return }
                notify("Couldn’t receive file", "\(offer.safeFilename): \(error.localizedDescription)")
            }
        }
    }

    /// Images also go on as image data, so apps that paste pictures (Slack, browsers) get pixels, not a file icon.
    private func write(fileAt url: URL, mimeType: String, hash: String) {
        lastSynced.note(hash)
        let item = NSPasteboardItem()
        item.setString(url.absoluteString, forType: .fileURL)
        if let type = UTType(mimeType: mimeType), type.conforms(to: .image), let data = try? Data(contentsOf: url) {
            item.setData(data, forType: NSPasteboard.PasteboardType(type.identifier))
            if type != .png, let png = NSBitmapImageRep(data: data)?.representation(using: .png, properties: [:]) {
                item.setData(png, forType: .png)
            }
        }
        pasteboard.clearContents()
        pasteboard.writeObjects([item])
        lastChangeCount = pasteboard.changeCount
    }

    /// One line, cut short, so a long clip does not fill the banner.
    func apply(_ otp: OtpDetected, senderLabel: String) {
        guard !paused, features.otp else { return }
        lastSynced.note(sha256(otp.code))
        pasteboard.clearContents()
        pasteboard.setString(otp.code, forType: .string)
        pasteboard.setData(Data(), forType: NSPasteboard.PasteboardType("org.nspasteboard.ConcealedType"))
        let changeCount = pasteboard.changeCount
        lastChangeCount = changeCount
        notify("Verification code copied", "Clears in \(Int(Self.otpLifetime)) seconds if unchanged.")
        otpClearTimer?.invalidate()
        otpClearTimer = Timer.scheduledTimer(withTimeInterval: Self.otpLifetime, repeats: false) { [weak self] _ in
            Task { @MainActor in
                guard let self, self.pasteboard.changeCount == changeCount else { return }
                self.pasteboard.clearContents()
                self.lastChangeCount = self.pasteboard.changeCount
            }
        }
    }
}
