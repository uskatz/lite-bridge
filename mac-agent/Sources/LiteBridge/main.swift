import AppKit
import LiteBridgeCore
import SwiftUI
import UserNotifications

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, UNUserNotificationCenterDelegate, NSMenuDelegate {
    private let statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private let statusLine = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    private let pauseItem = NSMenuItem(title: "Pause sync", action: #selector(togglePause), keyEquivalent: "")
    /// One item per phone online, or a single "end control" item; rebuilt each time the menu opens.
    private var controlItems: [NSMenuItem] = []
    private let updateItem = NSMenuItem(title: "", action: #selector(installUpdate), keyEquivalent: "")
    private let bridge = Bridge()
    private var settingsWindow: NSWindow?

    func applicationDidFinishLaunching(_ notification: Notification) {
        UNUserNotificationCenter.current().delegate = self
        buildMenu()
        bridge.onStateChange = { [weak self] in self?.render($0) }
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [bridge] _ in
            MainActor.assumeIsolated { bridge.reconnect() }
        }
        // Input must come back to the Mac before it sleeps or locks, or the user could not type the password.
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main) { [bridge] _ in
            MainActor.assumeIsolated { bridge.endControl() }
        }
        DistributedNotificationCenter.default().addObserver(forName: .init("com.apple.screenIsLocked"), object: nil, queue: .main) { [bridge] _ in
            MainActor.assumeIsolated { bridge.endControl() }
        }
        render(bridge.state)
        Hosting.shared.showRequest = { [weak self] in self?.openSettings() }
        if Hosting.shared.role == "host" { Hosting.shared.start() }
        bridge.start()
        if Hosting.shared.role.isEmpty || bridge.link == nil || ProcessInfo.processInfo.environment["LITEBRIDGE_SNAPSHOT"] != nil { openSettings() }
    }

    /// Opening the app again (Finder, Launchpad, Spotlight) shows settings, since it has no window otherwise.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        openSettings()
        return false
    }

    /// A menu-bar app counts as frontmost, and macOS hides banners from the frontmost app unless asked.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list]
    }

    private func buildMenu() {
        let menu = NSMenu()
        statusLine.isEnabled = false
        menu.addItem(statusLine)
        menu.addItem(.separator())
        pauseItem.target = self
        menu.addItem(pauseItem)
        updateItem.target = self
        updateItem.isHidden = true
        menu.addItem(updateItem)
        let settings = NSMenuItem(title: "Settings…", action: #selector(openSettings), keyEquivalent: ",")
        settings.target = self
        menu.addItem(settings)
        let reconnect = NSMenuItem(title: "Reconnect", action: #selector(reconnect), keyEquivalent: "r")
        reconnect.target = self
        menu.addItem(reconnect)
        menu.addItem(.separator())
        menu.addItem(NSMenuItem(title: "Quit LiteBridge", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        menu.delegate = self
        statusItem.menu = menu
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        controlItems.forEach(menu.removeItem)
        controlItems = makeControlItems()
        for (offset, item) in controlItems.enumerated() { menu.insertItem(item, at: 2 + offset) }
        switch bridge.updater.state {
        case .available(let update):
            updateItem.title = "Update to LiteBridge \(update.version)"
            updateItem.isEnabled = true
            updateItem.isHidden = false
        case .installing(let update):
            updateItem.title = "Installing LiteBridge \(update.version)…"
            updateItem.isEnabled = false
            updateItem.isHidden = false
        default:
            updateItem.isHidden = true
        }
    }

    @objc private func installUpdate() {
        bridge.updater.install()
    }

    /// The phone the toggle shortcut would control carries the shortcut and a check mark.
    private func makeControlItems() -> [NSMenuItem] {
        let shortcut = bridge.toggleShortcut.display
        if let device = bridge.controlling {
            let item = NSMenuItem(title: "Stop controlling \(device.label)  \(shortcut)", action: #selector(endControl), keyEquivalent: "")
            item.target = self
            return [item]
        }
        let online = bridge.phones.filter(\.online)
        guard !online.isEmpty else {
            let item = NSMenuItem(title: "No phone available", action: nil, keyEquivalent: "")
            item.isEnabled = false
            return [item]
        }
        let target = bridge.controlTarget?.id
        return online.map { phone in
            let chosen = phone.id == target && online.count > 1
            let title = "Control \(phone.label)" + (phone.id == target ? "  \(shortcut)" : "")
            let item = NSMenuItem(title: title, action: #selector(controlPhone(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = phone.id
            item.state = chosen ? .on : .off
            return item
        }
    }

    @objc private func controlPhone(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String, let phone = bridge.phones.first(where: { $0.id == id }) else { return }
        bridge.control(phone)
    }

    @objc private func endControl() {
        bridge.endControl()
    }

    private func render(_ state: HubClient.State) {
        let (symbol, status): (String, String) = switch state {
        case .notConfigured: ("link.badge.plus", "Connect to a hub")
        case .connecting: ("link", "Connecting to hub…")
        case .connected(let peers) where peers.isEmpty: ("link", "Connected to hub · Waiting for devices")
        case .connected(let peers): ("link.circle.fill", "Connected: " + peers.map(\.label).joined(separator: ", "))
        case .waiting(let reason): ("exclamationmark.triangle", "Waiting to reconnect: \(reason)")
        case .stopped(let stop): ("xmark.octagon", stop.message)
        }
        if let device = bridge.controlling {
            statusItem.button?.image = NSImage(systemSymbolName: "keyboard.fill", accessibilityDescription: "LiteBridge")
            statusLine.title = "Controlling \(device.label) · Press \(bridge.toggleShortcut.display) or both mouse buttons to return"
            return
        }
        var text = status
        let trips = bridge.roundTrips.sorted()
        if !trips.isEmpty {
            let median = trips[trips.count / 2], worst = trips[trips.count * 95 / 100]
            text += String(format: "\nRound trip %.0f ms (slow %.0f ms, %d samples)", median, worst, trips.count)
        }
        if let a = bridge.arrivals, a.moves > 0 {
            text += "\nPhone: \(a.moves) moves · \(a.over30) pauses over 30 ms · \(a.over100) over 100 ms · longest \(a.longest) ms"
        }
        statusItem.button?.image = NSImage(systemSymbolName: symbol, accessibilityDescription: "LiteBridge")
        statusLine.title = text
    }

    @objc private func togglePause() {
        bridge.paused.toggle()
        pauseItem.title = bridge.paused ? "Resume sync" : "Pause sync"
    }

    @objc private func openSettings() {
        if settingsWindow == nil {
            let window = NSWindow(contentViewController: NSHostingController(rootView: SettingsView(bridge: bridge)))
            window.title = "LiteBridge Settings"
            window.styleMask = [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]
            // The page draws its own sidebar and title bar under the window buttons, as System Settings does.
            // An empty toolbar only makes the title bar as tall as System Settings'.
            window.toolbar = NSToolbar()
            window.toolbarStyle = .unified
            window.titleVisibility = .hidden
            window.titlebarAppearsTransparent = true
            window.titlebarSeparatorStyle = .none
            window.setContentSize(NSSize(width: 780, height: 560))
            window.isReleasedWhenClosed = false
            settingsWindow = window
        }
        if let window = settingsWindow { place(window) }
        // A menu-bar app asking to activate is only a request since macOS 14, and the menu that was just
        // open often wins, leaving the window behind other apps. Ordering it front regardless always shows it.
        NSApp.activate()
        settingsWindow?.makeKeyAndOrderFront(nil)
        settingsWindow?.orderFrontRegardless()
        DispatchQueue.main.async { [weak self] in
            NSApp.activate()
            self?.settingsWindow?.makeKeyAndOrderFront(nil)
            // Nothing starts focused, so the name field does not open in editing mode.
            self?.settingsWindow?.makeFirstResponder(nil)
        }
        if let path = ProcessInfo.processInfo.environment["LITEBRIDGE_SNAPSHOT"] { snapshotSettings(to: path) }
    }

    /// With several displays the window would otherwise reopen wherever it first appeared, out of sight.
    /// It goes to the middle of the display the menu was clicked on, unless it is already there.
    private func place(_ window: NSWindow) {
        let mouse = NSEvent.mouseLocation
        guard let screen = NSScreen.screens.first(where: { NSMouseInRect(mouse, $0.frame, false) }) ?? NSScreen.main else { return }
        if window.isVisible, window.screen == screen { return }
        let area = screen.visibleFrame, size = window.frame.size
        let y = min(area.maxY - size.height, area.midY - size.height / 2)
        window.setFrameOrigin(NSPoint(x: area.midX - size.width / 2, y: max(area.minY, y)))
    }

    /// Writes the settings window as a PNG, for checking the layout without screen-recording permission.
    private func snapshotSettings(to path: String) {
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
            guard let view = self?.settingsWindow?.contentView?.superview,
                  let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
            view.cacheDisplay(in: view.bounds, to: rep)
            try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: path))
        }
    }

    @objc private func reconnect() {
        bridge.reconnect()
    }
}

// `LiteBridge --enroll <hub address> [name]` registers this Mac from a script, the same way the settings window does.
if CommandLine.arguments.count >= 3, CommandLine.arguments[1] == "--enroll" {
    let arguments = CommandLine.arguments
    Task { @MainActor in
        do {
            guard let address = HubAddress(arguments[2]) else { throw EnrollInputError.address }
            let link = try await enroll(at: address, label: arguments.count > 3 ? arguments[3] : Bridge.defaultName)
            try Settings.saveLink(link)
            print("enrolled as \(link.deviceID), certificate \(link.fingerprint)")
            exit(0)
        } catch {
            FileHandle.standardError.write(Data("\(error.localizedDescription)\n".utf8))
            exit(1)
        }
    }
    RunLoop.main.run()
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.accessory)
app.run()
