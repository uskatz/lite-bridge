import AppKit
import LiteBridgeCore
import ServiceManagement
import SwiftUI

/// What the settings window is editing. SwiftUI's @State is a macro the command-line tools
/// cannot expand, so the window keeps its fields in this object instead.
@MainActor
@Observable
final class SettingsForm {
    var address = Settings.lastAddress ?? ""
    var enrollName = Bridge.defaultName
    var error: String?
    var busy = false
    var name = ""
    var confirmForget = false
    var removing: DeviceInfo?
    /// Which key setting is waiting for a key press, if any.
    var recording: KeySetting?
    /// LITEBRIDGE_PAGE picks the first page, for snapshots of one page.
    var page: SettingsPage =
        SettingsPage(rawValue: ProcessInfo.processInfo.environment["LITEBRIDGE_PAGE"] ?? "") ?? .hub
    var search = ""

    func go(to next: SettingsPage) {
        guard next != page else { return }
        stopRecording()
        page = next
    }

    @ObservationIgnored private var keyMonitor: Any?

    enum KeySetting: Equatable { case languageKey, shortcut, action(PhoneAction) }

    /// Takes the next key pressed in the settings window, modifier keys included. Esc cancels.
    func recordLanguageKey(_ done: @escaping (UInt16) -> Void) {
        record(.languageKey, [.keyDown, .flagsChanged]) { event in
            if event.type == .flagsChanged {
                // Only a press: its own bit is set in the flags (Caps Lock reports presses only).
                let mask = KeyMap.deviceMask(forKeyCode: event.keyCode)
                guard event.keyCode == KeyMap.capsLock || mask.map({ UInt64(event.modifierFlags.rawValue) & $0 != 0 }) == true else { return false }
            }
            done(event.keyCode)
            return true
        }
    }

    /// Takes the next key combination that can serve as a shortcut; plain typing keys are ignored,
    /// and so is any combination `accept` turns down.
    func recordShortcut(_ setting: KeySetting, accept: @escaping (Shortcut) -> Bool) {
        record(setting, [.keyDown]) { event in
            let flags = event.modifierFlags
            let key = KeyMap.keyLabel(forKeyCode: event.keyCode) ?? (event.charactersIgnoringModifiers ?? "").uppercased()
            let shortcut = Shortcut(
                keyCode: event.keyCode, key: key.isEmpty ? KeyMap.name(forKeyCode: event.keyCode) : key,
                command: flags.contains(.command), option: flags.contains(.option),
                control: flags.contains(.control), shift: flags.contains(.shift)
            )
            return shortcut.isUsable && accept(shortcut)
        }
    }

    /// `take` returns true once it accepted the event; Esc alone cancels.
    private func record(_ setting: KeySetting, _ types: NSEvent.EventTypeMask, take: @escaping (NSEvent) -> Bool) {
        stopRecording()
        recording = setting
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: types) { [weak self] event in
            guard let self else { return event }
            let escape = event.type == .keyDown && event.keyCode == 0x35
                && event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty
            if escape || take(event) { stopRecording() }
            return nil
        }
    }

    func stopRecording() {
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
        keyMonitor = nil
        recording = nil
    }
}

/// One page per sidebar entry, laid out like System Settings.
enum SettingsPage: String, CaseIterable, Identifiable {
    case hub, devices, sharing, control, shortcuts, permissions, update

    var id: Self { self }

    var title: String {
        switch self {
        case .hub: "Hub"
        case .devices: "Devices"
        case .sharing: "Sharing"
        case .control: "Phone control"
        case .shortcuts: "Phone shortcuts"
        case .permissions: "Permissions & startup"
        case .update: "Updates"
        }
    }

    var symbol: String {
        switch self {
        case .hub: "server.rack"
        case .devices: "laptopcomputer.and.iphone"
        case .sharing: "doc.on.clipboard.fill"
        case .control: "cursorarrow.motionlines"
        case .shortcuts: "keyboard.fill"
        case .permissions: "lock.fill"
        case .update: "arrow.triangle.2.circlepath"
        }
    }

    var color: Color {
        switch self {
        case .hub: .blue
        case .devices: .teal
        case .sharing: .green
        case .control: .orange
        case .shortcuts: .purple
        case .permissions, .update: .gray
        }
    }

    /// Pages that only make sense once this Mac is on a hub.
    var needsLink: Bool { [.devices, .sharing, .control, .shortcuts].contains(self) }

    static let groups: [(String?, [SettingsPage])] = [
        (nil, [.hub, .devices]),
        ("Features", [.sharing, .control, .shortcuts]),
        ("App", [.permissions, .update]),
    ]
}

/// Colors of the settings window, light and dark, after the System Settings look.
private enum Palette {
    static let sidebar = dynamic(light: 0xF4F4F4, dark: 0x262626)
    static let content = dynamic(light: 0xFCFCFC, dark: 0x1E1E1E)
    static let card = dynamic(light: 0xFFFFFF, dark: 0x2A2A2A)
    static let line = dynamic(light: 0xE9E9E9, dark: 0x3A3A3A)
    static let selected = dynamic(light: 0xE4E4E4, dark: 0x3C3C3C)

    private static func dynamic(light: UInt32, dark: UInt32) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let hex = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light
            return NSColor(srgbRed: CGFloat(hex >> 16 & 0xFF) / 255, green: CGFloat(hex >> 8 & 0xFF) / 255, blue: CGFloat(hex & 0xFF) / 255, alpha: 1)
        })
    }
}

struct SettingsView: View {
    @Bindable var bridge: Bridge
    let form = SettingsForm()

    private var page: SettingsPage {
        form.page.needsLink && bridge.link == nil ? .hub : form.page
    }

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            VStack(spacing: 0) {
                topBar
                if let req = Hosting.shared.request {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("New device request").font(.headline)
                        Text((req.platform ?? "") + " · " + (req.ip ?? "")).bold()
                        Text(req.label ?? "Unknown").lineLimit(1)
                        Text("Verify the IP in Tailscale. Approval shares clipboard contents and codes.").font(.caption)
                        HStack {
                            Button("Deny") { Hosting.shared.decide(req, allow: false) }
                            Button("Approve device") { Hosting.shared.decide(req, allow: true) }.buttonStyle(.borderedProminent)
                        }
                    }.padding().frame(maxWidth: .infinity, alignment: .leading).background(Color.blue.opacity(0.1))
                }
                ScrollView {
                    VStack(alignment: .leading, spacing: 22) { content }
                        .padding(.horizontal, 28)
                        .padding(.top, 6)
                        .padding(.bottom, 28)
                }
            }
            .background(Palette.content)
        }
        .frame(minWidth: 760, minHeight: 500)
        .ignoresSafeArea()
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            bridge.refreshPermissions()
        }
        .onAppear { bridge.refreshPermissions() }
    }

    // MARK: Sidebar

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("Search", text: Bindable(form).search).textFieldStyle(.plain)
            }
            .padding(.horizontal, 10)
            .frame(height: 32)
            .background(Palette.card, in: Capsule())
            .overlay(Capsule().strokeBorder(Palette.line))
            .padding(.horizontal, 12)
            .padding(.top, 52)
            .padding(.bottom, 8)
            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(SettingsPage.groups, id: \.1) { title, pages in
                        let pages = shown(pages)
                        if !pages.isEmpty {
                            if let title {
                                Text(title)
                                    .font(.system(size: 12))
                                    .foregroundStyle(.secondary)
                                    .padding(.leading, 10)
                                    .padding(.top, 14)
                                    .padding(.bottom, 4)
                            }
                            ForEach(pages) { sidebarRow($0) }
                        }
                    }
                }
                .padding(.horizontal, 12)
            }
        }
        .frame(width: 232)
        .background(Palette.sidebar)
    }

    private func shown(_ pages: [SettingsPage]) -> [SettingsPage] {
        let query = form.search.trimmingCharacters(in: .whitespaces)
        return query.isEmpty ? pages : pages.filter { $0.title.localizedCaseInsensitiveContains(query) }
    }

    private func sidebarRow(_ item: SettingsPage) -> some View {
        let enabled = !item.needsLink || bridge.link != nil
        return Button { form.go(to: item) } label: {
            HStack(spacing: 9) {
                Image(systemName: item.symbol)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: 24, height: 24)
                    .background(item.color.gradient, in: RoundedRectangle(cornerRadius: 7))
                Text(item.title).font(.system(size: 14))
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 7)
            .frame(height: 34)
            .background(item == page ? Palette.selected : .clear, in: RoundedRectangle(cornerRadius: 9))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.4)
        .help(enabled ? "" : "Connect to a hub first")
    }

    // MARK: Page

    private var topBar: some View {
        Text(page.title)
            .font(.system(size: 14, weight: .medium))
            .frame(maxWidth: .infinity)
            .frame(height: 52)
    }

    @ViewBuilder private var content: some View {
        switch page {
        case .hub:
            RolePage(bridge: bridge, form: form)
        case .devices:
            DevicesPage(bridge: bridge, form: form)
        case .sharing:
            Card {
                Row("Clipboard text", hint: "Sync copied text across devices") { Switch(isOn: $bridge.features.text) }
                Line()
                Row("Images and files", hint: "Sync copied images and files") { Switch(isOn: $bridge.features.files) }
                Line()
                Row("Verification codes", hint: "Copy codes from your phone and clear them after 60 seconds") { Switch(isOn: $bridge.features.otp) }
                Line()
                Row("Notifications", hint: "Notify me when another device sends something") { Switch(isOn: $bridge.features.notifications) }
            }
        case .control:
            ControlPage(bridge: bridge, form: form)
        case .shortcuts:
            ShortcutsPage(bridge: bridge, form: form)
        case .permissions:
            PermissionsPage(bridge: bridge)
        case .update:
            UpdatePage(updater: bridge.updater)
        }
    }
}

// MARK: Building blocks

/// A rounded white group of rows, with an optional heading above and note below.
private struct Card<Content: View>: View {
    var title: String?
    var footer: String?
    @ViewBuilder let content: () -> Content

    init(_ title: String? = nil, footer: String? = nil, @ViewBuilder content: @escaping () -> Content) {
        self.title = title
        self.footer = footer
        self.content = content
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let title {
                Text(title).font(.system(size: 14, weight: .medium)).padding(.leading, 14)
            }
            VStack(spacing: 0) { content() }
                .background(Palette.card, in: RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Palette.line))
            if let footer {
                Text(footer)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 4)
            }
        }
    }
}

/// The divider between two rows of a card.
private struct Line: View {
    var body: some View {
        Rectangle().fill(Palette.line).frame(height: 1).padding(.horizontal, 14)
    }
}

/// A title, an optional hint under it, and the control on the right.
private struct Row<Control: View>: View {
    let title: String
    var hint: String?
    var icon: String?
    @ViewBuilder let control: () -> Control

    init(_ title: String, hint: String? = nil, icon: String? = nil, @ViewBuilder control: @escaping () -> Control) {
        self.title = title
        self.hint = hint
        self.icon = icon
        self.control = control
    }

    var body: some View {
        HStack(spacing: 12) {
            if let icon {
                Image(systemName: icon)
                    .font(.system(size: 13))
                    .foregroundStyle(.secondary)
                    .frame(width: 28, height: 28)
                    .background(Palette.content, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.line))
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.system(size: 14))
                if let hint {
                    Text(hint).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 12)
            control()
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .frame(minHeight: 48)
    }
}

private struct Switch: View {
    @Binding var isOn: Bool

    var body: some View {
        Toggle("", isOn: $isOn).toggleStyle(.switch).labelsHidden().controlSize(.small)
    }
}

// MARK: Pages

private struct RolePage: View {
    let bridge: Bridge
    @Bindable var form: SettingsForm
    let host = Hosting.shared

    var body: some View {
        if host.role.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Image(systemName: "rectangle.connected.to.line.below").font(.largeTitle).foregroundStyle(.blue)
                Text("Welcome to LiteBridge").font(.largeTitle.bold())
                Text("Share your clipboard, files and codes. Choose one computer to stay online.").foregroundStyle(.secondary)
                if bridge.link != nil {
                    Text("Your saved connection stays active. Disconnect it after choosing a role to switch hubs.").font(.caption)
                }
                Card {
                    Row("Host", hint: "Run the hub here and approve devices on this Mac.", icon: "server.rack") {
                        Button("Host on this Mac") { select("host") }.buttonStyle(.borderedProminent)
                    }
                    Line()
                    Row("Client", hint: "Use a hub on another computer.", icon: "link") {
                        Button("Join a hub") { select("client") }
                    }
                }
            }
        } else {
            if host.role == "host" {
                Card("Host on this Mac", footer: host.message) {
                    Row(host.address.isEmpty ? "Hub address" : host.address, hint: "Keep this Mac powered on and signed in.") {
                        if host.address.isEmpty {
                            Button("Retry") { host.start() }
                        } else {
                            Button("Copy address") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(host.address, forType: .string)
                            }
                        }
                    }
                }
            }
            if let link = bridge.link {
                Text("Disconnect below to change this computer’s role.").font(.caption)
                HubPage(bridge: bridge, link: link, form: form)
            } else {
                if host.role != "host" || !host.address.isEmpty {
                    EnrollPage(bridge: bridge, form: form)
                }
                Button(host.role == "host" ? "Stop hosting and change role" : "Change role") { select("") }
                    .disabled(form.busy || host.request != nil)
            }
        }
    }

    func select(_ role: String) {
        form.error = nil
        form.address = ""
        host.choose(role)
    }
}

private struct EnrollPage: View {
    let bridge: Bridge
    @Bindable var form: SettingsForm

    var body: some View {
        let local = Hosting.shared.role == "host"
        Card(local ? "Sync this Mac too" : "Join a hub", footer: local ? "Connect, then approve this Mac in this window." : "Enter the Tailscale address and approve on your host device.") {
            if !local {
                Row("Hub address") {
                    TextField("", text: $form.address, prompt: Text("100.x.y.z or hub.tailnet.ts.net"))
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 260)
                }
            }
            Line()
            Row("Mac name") {
                TextField("", text: $form.enrollName).textFieldStyle(.roundedBorder).frame(width: 260)
            }
            if let error = form.error {
                Line()
                Text(error)
                    .font(.callout)
                    .foregroundStyle(.red)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
            }
            Line()
            HStack {
                Spacer()
                if form.busy { ProgressView().controlSize(.small) }
                Button(local ? "Connect this Mac" : "Connect") { connect() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(form.busy || (!local && form.address.trimmingCharacters(in: .whitespaces).isEmpty))
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
        }
    }

    private func connect() {
        form.busy = true
        form.error = nil
        Task {
            do {
                try await bridge.enroll(address: Hosting.shared.role == "host" ? Hosting.shared.address : form.address, name: form.enrollName)
            } catch {
                form.error = error.localizedDescription
            }
            form.busy = false
        }
    }
}

private struct HubPage: View {
    let bridge: Bridge
    let link: HubLink
    @Bindable var form: SettingsForm

    var body: some View {
        Card {
            Row("Address", icon: "network") {
                Text(link.address.display).foregroundStyle(.secondary).textSelection(.enabled)
            }
            Line()
            Row("Status", icon: "dot.radiowaves.left.and.right") {
                HStack(spacing: 6) {
                    Circle().fill(status.color).frame(width: 8, height: 8)
                    Text(status.text).foregroundStyle(.secondary).lineLimit(1).truncationMode(.tail)
                }
                .help(status.text)
            }
            if case .stopped(let stop) = bridge.state, stop == .removed || stop == .wrongCertificate {
                Line()
                Row("Register again to connect", icon: "exclamationmark.triangle") {
                    Button("Register again") { bridge.forgetHub() }
                }
            }
            Line()
            Row("Mac name", icon: "laptopcomputer") {
                TextField("", text: $form.name, prompt: Text("Connect to edit"))
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 220)
                    .disabled(bridge.thisDevice == nil)
                    .onSubmit { bridge.rename(to: form.name) }
                    .onAppear { form.name = bridge.thisDevice?.label ?? "" }
                    .onChange(of: bridge.thisDevice?.label) { _, label in form.name = label ?? form.name }
            }
            Line()
            Row("Certificate fingerprint", icon: "checkmark.shield") {
                Text(link.fingerprint.prefix(32).chunked(by: 4))
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .help(link.fingerprint)
            }
        }
        Card {
            Row("Disconnect from hub", hint: "Remove this Mac from the hub and delete its saved token") {
                Button("Disconnect…", role: .destructive) { form.confirmForget = true }
            }
        }
        .confirmationDialog("Disconnect from the hub?", isPresented: $form.confirmForget) {
            Button("Disconnect", role: .destructive) { bridge.forgetHub() }
        } message: {
            Text("This removes your Mac and deletes its token. Enter the hub address again to reconnect.")
        }
    }

    private var status: (text: String, color: Color) {
        switch bridge.state {
        case .notConfigured: ("Setup required", .gray)
        case .connecting: ("Connecting…", .yellow)
        case .connected: ("Connected", .green)
        case .waiting(let reason): ("Waiting to reconnect: \(reason)", .orange)
        case .stopped(let stop): (stop.message, .red)
        }
    }
}

private struct DevicesPage: View {
    let bridge: Bridge
    @Bindable var form: SettingsForm

    var body: some View {
        Card("Registered devices") {
            if bridge.otherDevices.isEmpty {
                Text(bridge.devices.isEmpty ? "Connect to the hub to see devices." : "No other devices yet. Enter the same hub address on your phone.")
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
            }
            ForEach(Array(bridge.otherDevices.enumerated()), id: \.element.id) { index, device in
                if index > 0 { Line() }
                Row(device.label, icon: device.platform == "android" ? "smartphone" : device.platform == "windows" ? "pc" : "laptopcomputer") {
                    HStack(spacing: 8) {
                        Circle().fill(device.online ? Color.green : Color.gray.opacity(0.5)).frame(width: 8, height: 8)
                        Text(device.online ? "Online" : "Offline").foregroundStyle(.secondary)
                        Button { form.removing = device } label: { Image(systemName: "minus.circle") }
                            .buttonStyle(.borderless)
                            .help("Remove from hub")
                    }
                }
            }
        }
        .confirmationDialog("Remove \(form.removing?.label ?? "") from the hub?", isPresented: Binding(get: { form.removing != nil }, set: { if !$0 { form.removing = nil } })) {
            Button("Remove", role: .destructive) {
                if let removing = form.removing { bridge.remove(removing) }
            }
        } message: {
            Text("This device will disconnect immediately and must register again to reconnect.")
        }
    }
}

private struct ControlPage: View {
    let bridge: Bridge
    let form: SettingsForm

    var body: some View {
        Card(footer: "Press both mouse buttons together to return to your Mac.") {
            Row("Phone to control", hint: "If unavailable, use another connected phone") {
                Picker("", selection: Binding(get: { bridge.preferredTargetID }, set: { bridge.preferredTargetID = $0 })) {
                    Text("Automatic (first connected)").tag(String?.none)
                    ForEach(bridge.phones) { phone in
                        Text(phone.online ? phone.label : "\(phone.label) (offline)").tag(Optional(phone.id))
                    }
                    // Until the hub lists devices, the saved choice still needs a row to show.
                    if let id = bridge.preferredTargetID, !bridge.phones.contains(where: { $0.id == id }) {
                        Text("Saved phone").tag(Optional(id))
                    }
                }
                .labelsHidden()
                .fixedSize()
            }
            Line()
            KeyRow(form: form, setting: .shortcut, title: "Switch control", hint: "Switch between your Mac and phone",
                   value: bridge.toggleShortcut.display, prompt: "Press shortcut… (Esc cancels)") {
                form.recordShortcut(.shortcut) { bridge.bindToggle(to: $0); return true }
            }
            Line()
            KeyRow(form: form, setting: .languageKey, title: "Keyboard language", hint: "Switch between Korean and English while controlling the phone",
                   value: KeyMap.name(forKeyCode: bridge.languageKey), prompt: "Press a key… (Esc cancels)") {
                form.recordLanguageKey { bridge.languageKey = $0 }
            }
            Line()
            Row("Send mouse movement over UDP (experimental)", hint: "Reduces delays on mobile networks. Applies next session.") {
                Switch(isOn: Binding(get: { bridge.udpInput }, set: { bridge.udpInput = $0 }))
            }
        }
    }
}

/// Shortcuts for what a phone keyboard lacks: Home, Back, Recents and the like.
private struct ShortcutsPage: View {
    let bridge: Bridge
    let form: SettingsForm

    var body: some View {
        Card(footer: "These shortcuts work only during phone control. The switch shortcut is reserved. Reusing a shortcut removes its previous assignment.") {
            ForEach(Array(PhoneAction.allCases.enumerated()), id: \.element) { index, action in
                if index > 0 { Line() }
                let shortcut = bridge.phoneShortcuts[action]
                KeyRow(form: form, setting: .action(action), title: action.title, value: shortcut?.display ?? "None", prompt: "Press shortcut… (Esc cancels)") {
                    form.recordShortcut(.action(action)) { shortcut in
                        guard !shortcut.sameKeys(as: bridge.toggleShortcut) else { return false }
                        bridge.bind(action, to: shortcut)
                        return true
                    }
                } clear: {
                    shortcut.map { _ in { bridge.bind(action, to: nil) } }
                }
            }
        }
        Card {
            Row("Restore all default shortcuts") {
                Button("Reset") {
                    form.stopRecording()
                    for action in PhoneAction.allCases { bridge.bind(action, to: PhoneAction.defaults[action]) }
                }
            }
        }
    }
}

/// A setting that takes a key press: shows the current value, or the prompt while recording.
private struct KeyRow: View {
    let form: SettingsForm
    let setting: SettingsForm.KeySetting
    let title: String
    var hint: String?
    let value: String
    let prompt: String
    let record: () -> Void
    var clear: () -> (() -> Void)? = { nil }

    var body: some View {
        Row(title, hint: hint) {
            HStack {
                Text(form.recording == setting ? prompt : value).foregroundStyle(.secondary)
                Button(form.recording == setting ? "Cancel" : "Change") {
                    if form.recording == setting { form.stopRecording() } else { record() }
                }
                if let clear = clear(), form.recording != setting {
                    Button { clear() } label: { Image(systemName: "xmark.circle.fill") }
                        .buttonStyle(.borderless)
                        .foregroundStyle(.secondary)
                        .help("Clear shortcut")
                } else if case .action = setting {
                    // Keeps the Change buttons in one column whether or not a row has a shortcut to clear.
                    Image(systemName: "xmark.circle.fill").hidden()
                }
            }
        }
    }
}

private struct UpdatePage: View {
    @Bindable var updater: Updater

    var body: some View {
        Card(footer: Updater.canUpdate
            ? "Checks GitHub Releases every 12 hours and verifies the developer signature before installing."
            : "Development builds do not update automatically.") {
            Row("Current version") {
                Text(Updater.currentVersion?.description ?? "Development build").foregroundStyle(.secondary)
            }
            if Updater.canUpdate {
                Line()
                Row("Check automatically") { Switch(isOn: $updater.automatic) }
                Line()
                Row(status, hint: detail) {
                    switch updater.state {
                    case .idle, .upToDate, .failed:
                        Button("Check now") { updater.check() }
                    case .checking, .installing:
                        ProgressView().controlSize(.small)
                    case .available:
                        Button("Install and reopen") { updater.install() }.buttonStyle(.borderedProminent)
                    }
                }
            }
        }
    }

    private var status: String {
        switch updater.state {
        case .idle: "Not checked"
        case .checking: "Checking…"
        case .upToDate: "Up to date"
        case .available(let update): "New version \(update.version)"
        case .installing(let update): "Downloading \(update.version)…"
        case .failed(let message): message
        }
    }

    private var detail: String? {
        if case .available(let update) = updater.state {
            return update.summary
        }
        return updater.lastChecked.map { "Last checked: \($0.formatted(date: .abbreviated, time: .shortened))" }
    }
}

private struct PermissionsPage: View {
    let bridge: Bridge

    var body: some View {
        Card {
            Row("Notifications", hint: "Get alerts for clipboard items and codes", icon: "bell") {
                switch bridge.notificationStatus {
                case .authorized, .provisional, .ephemeral:
                    Text("Allowed").foregroundStyle(.secondary)
                case .notDetermined:
                    Button("Allow notifications") { bridge.requestNotifications() }
                default:
                    Button("Notification settings") { openNotificationSettings() }
                }
            }
            Line()
            Row("Accessibility", hint: "Control your phone with your Mac keyboard and mouse", icon: "accessibility") {
                if bridge.accessibilityTrusted {
                    Text("Allowed").foregroundStyle(.secondary)
                } else {
                    Button("Allow accessibility") { InputCapture.requestTrust() }
                }
            }
            Line()
            Row("Open at login", icon: "power") {
                Switch(isOn: Binding(
                    get: { bridge.loginItemStatus == .enabled || bridge.loginItemStatus == .requiresApproval },
                    set: { bridge.setLaunchAtLogin($0) }
                ))
            }
            if bridge.loginItemStatus == .requiresApproval {
                Line()
                Row("Allow LiteBridge in System Settings") {
                    Button("Open login items") { SMAppService.openSystemSettingsLoginItems() }
                }
            }
        }
    }

    private func openNotificationSettings() {
        let id = Bundle.main.bundleIdentifier ?? ""
        let url = URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=\(id)")!
        NSWorkspace.shared.open(url)
    }
}

private extension StringProtocol {
    func chunked(by size: Int) -> String {
        stride(from: 0, to: count, by: size).map { offset -> String in
            let start = index(startIndex, offsetBy: offset)
            return String(self[start..<(index(start, offsetBy: size, limitedBy: endIndex) ?? endIndex)])
        }.joined(separator: " ")
    }
}
