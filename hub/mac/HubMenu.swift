import AppKit
import ServiceManagement

// Only accept a unique tunnel carrying both Tailscale address families.
// The App Store CLI can be unavailable when a menu bar app starts at login.
func tunnelAddress() -> String? {
    var head: UnsafeMutablePointer<ifaddrs>?
    guard getifaddrs(&head) == 0, let first = head else { return nil }
    defer { freeifaddrs(first) }
    var tunnels = Set<String>()
    var ipv4 = [String: String]()
    for node in sequence(first: first, next: { $0.pointee.ifa_next }) {
        let entry = node.pointee
        guard let address = entry.ifa_addr, entry.ifa_flags & UInt32(IFF_UP) != 0 else { continue }
        let name = String(cString: entry.ifa_name)
        guard name.hasPrefix("utun") else { continue }
        var buffer = [CChar](repeating: 0, count: Int(NI_MAXHOST))
        guard getnameinfo(address, socklen_t(address.pointee.sa_len), &buffer,
                          socklen_t(buffer.count), nil, 0, NI_NUMERICHOST) == 0 else { continue }
        let ip = String(decoding: buffer.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
        if ip.hasPrefix("fd7a:115c:a1e0:") { tunnels.insert(name) }
        let parts = ip.split(separator: ".")
        if parts.count == 4, parts[0] == "100", (64...127).contains(Int(parts[1]) ?? 0) {
            ipv4[name] = ip
        }
    }
    let candidates = tunnels.compactMap { ipv4[$0] }
    return candidates.count == 1 ? candidates.first : nil
}

func tailscaleAddress() -> String? {
    if let ip = tunnelAddress() { return ip }
    for path in ["/Applications/Tailscale.app/Contents/MacOS/Tailscale",
                 "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale"]
        where FileManager.default.isExecutableFile(atPath: path) {
        let process = Process()
        let pipe = Pipe()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = ["ip", "-4"]
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        do { try process.run() } catch { continue }
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { continue }
        let ip = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let octets = ip.split(separator: ".", omittingEmptySubsequences: false)
        guard octets.count == 4, octets.allSatisfy({ UInt8($0) != nil }),
              octets[0] == "100", (64...127).contains(Int(octets[1]) ?? 0) else { continue }
        return ip
    }
    return nil
}

@MainActor
final class HubMenu: NSObject, NSApplicationDelegate {
    let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    let status = NSMenuItem(title: "Waiting for Tailscale…", action: nil, keyEquivalent: "")
    let login = NSMenuItem(title: "Open at login", action: #selector(toggleLogin), keyEquivalent: "")
    let directory = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".lite-bridge")
    var child: Process?
    var checking = false
    var currentIP: String?
    var activity: NSObjectProtocol?

    func applicationDidFinishLaunching(_ notification: Notification) {
        item.button?.title = "LB Hub"
        let menu = NSMenu()
        menu.addItem(status)
        menu.addItem(withTitle: "New devices require approval", action: nil, keyEquivalent: "")
        menu.addItem(.separator())
        login.target = self
        menu.addItem(login)
        menu.addItem(withTitle: "Quit LiteBridge Hub", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        item.menu = menu
        if !UserDefaults.standard.bool(forKey: "configured") {
            if SMAppService.mainApp.status == .notRegistered { try? SMAppService.mainApp.register() }
            UserDefaults.standard.set(true, forKey: "configured")
        }
        // Allow display sleep, but keep an awake home Mac serving during idle time.
        activity = ProcessInfo.processInfo.beginActivity(options: [.idleSystemSleepDisabled], reason: "LiteBridge home hub")
        refresh()
        Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { _ in
            Task { @MainActor in self.refresh() }
        }
    }

    @objc func toggleLogin() {
        do {
            switch SMAppService.mainApp.status {
            case .enabled: try SMAppService.mainApp.unregister()
            case .requiresApproval: SMAppService.openSystemSettingsLoginItems()
            default: try SMAppService.mainApp.register()
            }
        } catch { SMAppService.openSystemSettingsLoginItems() }
        refresh()
    }

    func refresh() {
        login.state = SMAppService.mainApp.status == .enabled ? .on : .off
        login.title = SMAppService.mainApp.status == .requiresApproval ? "Allow in Login Items…" : "Open at login"
        guard !checking else { return }
        checking = true
        DispatchQueue.global(qos: .utility).async {
            let address = tailscaleAddress()
            DispatchQueue.main.async {
                self.checking = false
                self.reconcile(address)
            }
        }
    }

    func reconcile(_ address: String?) {
        if child?.isRunning == true {
            if address == currentIP { return }
            child?.terminate()
            status.title = "Waiting for Tailscale…"
            return
        }
        guard let ip = address, let bin = Bundle.main.executableURL?.deletingLastPathComponent() else {
            status.title = "Waiting for Tailscale…"
            return
        }
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                    attributes: [.posixPermissions: 0o700])
            let process = Process()
            process.executableURL = bin.appendingPathComponent("lite-bridge-hub")
            process.arguments = ["serve"]
            process.currentDirectoryURL = directory
            process.environment = ["HOME": NSHomeDirectory(), "PATH": "/usr/bin:/bin",
                "LITEBRIDGE_HOST": ip, "LITEBRIDGE_PORT": "18420", "LITEBRIDGE_DATA_DIR": directory.path,
                "LITEBRIDGE_APPROVER": bin.appendingPathComponent("Approve").path]
            process.terminationHandler = { process in
                DispatchQueue.main.async {
                    guard self.child === process else { return }
                    self.status.title = "Hub stopped. Retrying…"
                }
            }
            try process.run()
            child = process
            currentIP = ip
            status.title = "Hub address   \(ip):18420"
        } catch { status.title = error.localizedDescription }
    }

    func applicationWillTerminate(_ notification: Notification) {
        if child?.isRunning == true { child?.terminate() }
        if let activity { ProcessInfo.processInfo.endActivity(activity) }
    }
}

let app = NSApplication.shared
let delegate = HubMenu()
app.delegate = delegate
app.run()
