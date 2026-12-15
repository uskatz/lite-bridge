import AppKit
import LiteBridgeCore
import Observation
import Security

/// Finds newer releases on GitHub and installs them: downloads the DMG, checks that its app is
/// signed by the same Developer ID team as this one, swaps it in place and relaunches.
@MainActor
@Observable
final class Updater {
    enum State: Equatable {
        case idle
        case checking
        case upToDate
        case available(AvailableUpdate)
        case installing(AvailableUpdate)
        case failed(String)
    }

    private(set) var state = State.idle
    private(set) var lastChecked: Date?
    var automatic = UserDefaults.standard.object(forKey: "autoUpdateCheck") as? Bool ?? true {
        didSet {
            UserDefaults.standard.set(automatic, forKey: "autoUpdateCheck")
            schedule()
        }
    }

    @ObservationIgnored var notify: (String, String) -> Void = { _, _ in }
    @ObservationIgnored private var timer: Timer?
    private static let interval: TimeInterval = 12 * 60 * 60

    static var currentVersion: AppVersion? {
        (Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String).flatMap(AppVersion.init)
    }

    /// A copy run with `swift run` has no version, and a dev build must not replace itself with the release.
    static var canUpdate: Bool { currentVersion != nil && Bundle.main.bundleIdentifier == "com.litebridge.mac" }

    var available: AvailableUpdate? {
        if case .available(let update) = state { return update }
        return nil
    }

    func start() {
        schedule()
        if automatic { check(quietly: true) }
    }

    private func schedule() {
        timer?.invalidate()
        timer = nil
        guard automatic else { return }
        timer = Timer.scheduledTimer(withTimeInterval: Self.interval, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.check(quietly: true) }
        }
    }

    /// `quietly` keeps a failed background check from replacing what the settings window shows.
    func check(quietly: Bool = false) {
        guard Self.canUpdate, let current = Self.currentVersion else { return }
        if case .checking = state { return }
        if case .installing = state { return }
        let previous = state
        state = .checking
        Task {
            do {
                var request = URLRequest(url: Releases.latestURL)
                request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
                let (data, response) = try await URLSession.shared.data(for: request)
                guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw UpdateError.server }
                lastChecked = Date()
                if let update = Releases.update(fromLatest: data, current: current, fileExtension: ".dmg") {
                    state = .available(update)
                    announce(update)
                } else {
                    state = .upToDate
                }
            } catch {
                state = quietly ? previous : .failed("Update check failed: \(error.localizedDescription)")
            }
        }
    }

    /// Tells the user once per version, so the 12-hour check does not repeat itself.
    private func announce(_ update: AvailableUpdate) {
        let key = "announcedUpdate"
        guard UserDefaults.standard.string(forKey: key) != update.version.description else { return }
        UserDefaults.standard.set(update.version.description, forKey: key)
        notify("LiteBridge \(update.version) update", "Install from the menu bar or Settings.")
    }

    func install() {
        guard let update = available else { return }
        state = .installing(update)
        Task {
            do {
                let staged = try await stage(update)
                try relaunch(replacing: Bundle.main.bundleURL, with: staged)
            } catch {
                state = .failed((error as? LocalizedError)?.errorDescription ?? error.localizedDescription)
            }
        }
    }

    /// Downloads the DMG and copies its app out, verified, into a fresh temporary folder.
    private func stage(_ update: AvailableUpdate) async throws -> URL {
        let (download, response) = try await URLSession.shared.download(from: update.download)
        guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw UpdateError.server }
        let work = FileManager.default.temporaryDirectory.appendingPathComponent("LiteBridge-update-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: work, withIntermediateDirectories: true)
        let dmg = work.appendingPathComponent("LiteBridge.dmg")
        try FileManager.default.moveItem(at: download, to: dmg)
        let mount = work.appendingPathComponent("mount")
        try await run("/usr/bin/hdiutil", "attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", mount.path, dmg.path)
        let staged = work.appendingPathComponent("LiteBridge.app")
        do {
            try await run("/usr/bin/ditto", mount.appendingPathComponent("LiteBridge.app").path, staged.path)
        } catch {
            try? await run("/usr/bin/hdiutil", "detach", "-force", mount.path)
            throw error
        }
        try? await run("/usr/bin/hdiutil", "detach", "-force", mount.path)
        try verify(staged, expected: update.version)
        return staged
    }

    /// The new app must carry this app's bundle id, the version the release names, and a valid
    /// signature from this app's Developer ID team.
    private func verify(_ app: URL, expected: AppVersion) throws {
        guard let bundle = Bundle(url: app), bundle.bundleIdentifier == Bundle.main.bundleIdentifier,
              (bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String).flatMap(AppVersion.init) == expected
        else { throw UpdateError.wrongApp }
        guard let team = Self.teamIdentifier() else { throw UpdateError.unsigned }
        var code: SecStaticCode?
        var requirement: SecRequirement?
        let text = "anchor apple generic and certificate leaf[subject.OU] = \"\(team)\"" as CFString
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
              SecRequirementCreateWithString(text, [], &requirement) == errSecSuccess,
              SecStaticCodeCheckValidity(code, SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSStrictValidate), requirement) == errSecSuccess
        else { throw UpdateError.badSignature }
    }

    /// The Developer ID team that signed this running app; nil for an ad-hoc build.
    private static func teamIdentifier() -> String? {
        var code: SecCode?
        var staticCode: SecStaticCode?
        var info: CFDictionary?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
              SecCodeCopyStaticCode(code, [], &staticCode) == errSecSuccess, let staticCode,
              SecCodeCopySigningInformation(staticCode, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess
        else { return nil }
        return (info as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] as? String
    }

    /// Swaps the bundles while still running, putting the old one back if the new one cannot go in,
    /// then leaves a shell to open the new app once this one has quit.
    private func relaunch(replacing current: URL, with staged: URL) throws {
        let files = FileManager.default
        let work = staged.deletingLastPathComponent()
        let old = work.appendingPathComponent("LiteBridge-old.app")
        let folder = current.deletingLastPathComponent().path
        do { try files.moveItem(at: current, to: old) } catch { throw UpdateError.notWritable(folder) }
        do {
            try files.moveItem(at: staged, to: current)
        } catch {
            try? files.moveItem(at: old, to: current)
            throw UpdateError.notWritable(folder)
        }
        let script = """
        while /bin/kill -0 "$1" 2>/dev/null; do /bin/sleep 0.2; done
        /usr/bin/open "$2"
        /bin/rm -rf "$3"
        """
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", script, "sh", String(getpid()), current.path, work.path]
        try process.run()
        NSApp.terminate(nil)
    }

    private func run(_ tool: String, _ arguments: String...) async throws {
        try await withCheckedThrowingContinuation { continuation in
            let process = Process()
            process.executableURL = URL(fileURLWithPath: tool)
            process.arguments = arguments
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            process.terminationHandler = { process in
                if process.terminationStatus == 0 {
                    continuation.resume()
                } else {
                    continuation.resume(throwing: UpdateError.tool((tool as NSString).lastPathComponent, process.terminationStatus))
                }
            }
            do { try process.run() } catch { continuation.resume(throwing: error) }
        }
    }
}

enum UpdateError: LocalizedError {
    case server, wrongApp, unsigned, badSignature
    case notWritable(String)
    case tool(String, Int32)

    var errorDescription: String? {
        switch self {
        case .server: "GitHub didn’t respond. Try again later."
        case .wrongApp: "No matching LiteBridge app in the download."
        case .unsigned: "This build can’t install updates automatically. Download from Releases."
        case .badSignature: "Signature mismatch. Update canceled."
        case .notWritable(let path): "Can’t write to \(path). Install manually from Releases."
        case .tool(let name, let status): "\(name) failed (\(status))."
        }
    }
}
