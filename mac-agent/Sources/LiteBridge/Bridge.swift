import AppKit
import LiteBridgeCore
import Observation
import ServiceManagement
import UserNotifications

/// The app's state and the actions the menu and the settings window call.
@MainActor
@Observable
final class Bridge {
    private(set) var link: HubLink?
    private(set) var state: HubClient.State = .notConfigured
    /// Every device on the hub, this Mac included, from the latest HELLO.
    private(set) var devices: [DeviceInfo] = []
    private(set) var notificationStatus: UNAuthorizationStatus = .notDetermined
    private(set) var loginItemStatus: SMAppService.Status = SMAppService.mainApp.status
    var features = Settings.features {
        didSet {
            Settings.features = features
            clipboard.features = features
        }
    }
    var paused = false {
        didSet { clipboard.paused = paused }
    }
    /// The phone this Mac's keyboard and mouse are driving, if any.
    private(set) var controlling: DeviceInfo? {
        didSet { onStateChange(state) }
    }
    private(set) var accessibilityTrusted = InputCapture.trusted
    /// Round trips of input probes during the latest control session, in milliseconds.
    private(set) var roundTrips: [Double] = [] {
        didSet { onStateChange(state) }
    }
    /// How evenly movement reached the phone in the latest session, as the phone reports it.
    private(set) var arrivals: (moves: Int, over30: Int, over100: Int, longest: Int)?
    var toggleShortcut = Settings.toggleShortcut {
        didSet {
            Settings.toggleShortcut = toggleShortcut
            hotKey?.register(toggleShortcut)
            configureCapture()
        }
    }
    private(set) var phoneShortcuts = Settings.phoneShortcuts {
        didSet {
            Settings.phoneShortcuts = phoneShortcuts
            configureCapture()
        }
    }
    /// The phone the user chose to control; nil means the first phone online.
    var preferredTargetID = Settings.controlTargetID {
        didSet {
            Settings.controlTargetID = preferredTargetID
            if controlling != nil, let target = controlTarget { switchControl(to: target) }
        }
    }
    /// Experiment: mouse movement over UDP instead of the WebSocket. Takes effect on the next control session.
    var udpInput = UserDefaults.standard.object(forKey: "udpInput") as? Bool ?? true {
        didSet { UserDefaults.standard.set(udpInput, forKey: "udpInput") }
    }
    var languageKey = Settings.languageKey {
        didSet {
            Settings.languageKey = languageKey
            configureCapture()
        }
    }

    let updater = Updater()

    @ObservationIgnored var onStateChange: (HubClient.State) -> Void = { _ in }
    @ObservationIgnored private let hub = HubClient()
    @ObservationIgnored private var clipboard: ClipboardSync!
    @ObservationIgnored private let capture = InputCapture()
    @ObservationIgnored private var hotKey: ControlHotKey?
    /// Tags this session's latency probes, so a reply from a phone controlled earlier is dropped.
    @ObservationIgnored private var probeSession: UInt32 = 0

    init() {
        clipboard = ClipboardSync(hub: hub) { [weak self] title, body in self?.notify(title, body) }
        clipboard.features = features
        updater.notify = { [weak self] in self?.notify($0, $1) }
        hub.onState = { [weak self] state in
            guard let self else { return }
            self.state = state
            // Online dots go stale the moment the socket drops; the next HELLO brings a fresh list.
            if case .connected = state {} else {
                devices = []
                endControl(tellHub: false)
            }
            onStateChange(state)
        }
        hub.onFrame = { [weak self] in self?.handle($0) }
        hub.onBinary = { [weak self] in self?.probeReturned($0) }
        configureCapture()
        capture.onPacket = { [hub] in hub.sendBinary($0) }
        capture.onEnd = { [weak self] in self?.endControl() }
        capture.onAction = { [weak self] in self?.perform($0) }
        hotKey = ControlHotKey { [weak self] in self?.toggleControl() }
        hotKey?.register(toggleShortcut)
    }

    private func configureCapture() {
        capture.languageKey = languageKey
        capture.toggleShortcut = toggleShortcut
        capture.phoneShortcuts = phoneShortcuts
    }

    /// Binds `shortcut` to `action`, taking it away from any other action; nil unbinds.
    func bind(_ action: PhoneAction, to shortcut: Shortcut?) {
        var bindings = phoneShortcuts.filter { other in shortcut.map { !other.value.sameKeys(as: $0) } ?? true }
        bindings[action] = shortcut
        phoneShortcuts = bindings
    }

    /// Sets the toggle shortcut, unbinding a phone action that had the same keys.
    func bindToggle(to shortcut: Shortcut) {
        phoneShortcuts = phoneShortcuts.filter { !$0.value.sameKeys(as: shortcut) }
        toggleShortcut = shortcut
    }

    /// Every phone registered on the hub, online or not.
    var phones: [DeviceInfo] { otherDevices.filter { $0.platform == "android" } }

    /// The phone that "start control" drives.
    var controlTarget: DeviceInfo? { LiteBridgeCore.controlTarget(among: otherDevices, preferred: preferredTargetID) }

    func toggleControl() {
        if controlling != nil { endControl() } else { startControl() }
    }

    /// Controls `phone` from now on: starts control, or moves an ongoing one over to it.
    func control(_ phone: DeviceInfo) {
        preferredTargetID = phone.id
        if controlling == nil { startControl() }
    }

    private func perform(_ action: PhoneAction) {
        if let code = action.androidKeyCode { return hub.sendBinary(InputPacket.phoneKey(code)) }
        switch action {
        case .nextPhone:
            guard let current = controlling, let next = nextControlTarget(after: current.id, among: otherDevices) else { return }
            preferredTargetID = next.id
        default:
            break
        }
    }

    /// Keeps the Mac's input captured and points it at another phone. The hub ends the old route
    /// ("switched") and the old phone lets go of every key and button.
    private func switchControl(to target: DeviceInfo) {
        guard let current = controlling, current.id != target.id else { return }
        capture.udpMoves?.close()
        capture.udpMoves = nil
        roundTrips = []
        arrivals = nil
        controlling = target
        hub.send(encodeControl(active: true, target: target.id))
        sendProbe()
    }

    func startControl() {
        guard controlling == nil, let target = controlTarget else { return }
        guard InputCapture.trusted else {
            InputCapture.requestTrust()
            return
        }
        guard capture.start() else { return }
        roundTrips = []
        arrivals = nil
        controlling = target
        hub.send(encodeControl(active: true, target: target.id))
        sendProbe()
    }

    /// `tellHub` is false when the hub already ended it or the connection is gone.
    func endControl(tellHub: Bool = true) {
        capture.stop()
        capture.udpMoves?.close()
        capture.udpMoves = nil
        guard let target = controlling else { return }
        controlling = nil
        if tellHub { hub.send(encodeControl(active: false, target: target.id)) }
    }

    /// Measures input latency: the phone echoes the probe, which carries the send time.
    /// Each call starts a new probe chain and retires the previous one.
    private func sendProbe() {
        probeSession &+= 1
        sendProbe(session: probeSession)
    }

    private func sendProbe(session: UInt32) {
        var packet = Data([0x7F])
        withUnsafeBytes(of: DispatchTime.now().uptimeNanoseconds.bigEndian) { packet.append(contentsOf: $0) }
        withUnsafeBytes(of: session.bigEndian) { packet.append(contentsOf: $0) }
        hub.sendBinary(packet)
    }

    private func probeReturned(_ packet: Data) {
        let bytes = [UInt8](packet)
        if bytes.count == 13, bytes[0] == 0x7E {
            let u16 = { (i: Int) in Int(bytes[i]) << 8 | Int(bytes[i + 1]) }
            let moves = bytes[1...4].reduce(0) { $0 << 8 | Int($1) }
            arrivals = (moves, u16(5), u16(9), u16(11))
            return
        }
        guard bytes.count == 13, bytes[0] == 0x7F else { return }
        let session = bytes[9...12].reduce(UInt32(0)) { $0 << 8 | UInt32($1) }
        guard session == probeSession else { return }
        let sent = bytes[1...8].reduce(UInt64(0)) { $0 << 8 | UInt64($1) }
        let ms = Double(DispatchTime.now().uptimeNanoseconds &- sent) / 1_000_000
        roundTrips.append(ms)
        if controlling != nil {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in
                guard let self, controlling != nil, session == probeSession else { return }
                sendProbe(session: session)
            }
        }
    }

    func start() {
        link = Settings.link
        hub.configure(link)
        clipboard.start()
        registerLoginItemOnFirstLaunch()
        requestNotifications()
        updater.start()
    }

    func requestNotifications() {
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in
            Task { @MainActor in self.refreshPermissions() }
        }
    }

    var thisDevice: DeviceInfo? { devices.first { $0.id == link?.deviceID } }
    var otherDevices: [DeviceInfo] { devices.filter { $0.id != link?.deviceID } }

    func enroll(address text: String, name: String) async throws {
        guard let address = HubAddress(text) else { throw EnrollInputError.address }
        let label = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let link = try await LiteBridge.enroll(at: address, label: label.isEmpty ? Self.defaultName : label)
        try Settings.saveLink(link)
        self.link = link
        hub.configure(link)
    }

    /// Leaves the hub: removes this device there when connected, then forgets the token here.
    func forgetHub() {
        guard let id = link?.deviceID else { return }
        do { try Settings.saveLink(nil) } catch {
            NSAlert(error: error).runModal()
            return
        }
        link = nil
        hub.send(encodeRemove(deviceID: id)) { [hub] in hub.configure(nil) }
    }

    func rename(to label: String) {
        let label = label.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !label.isEmpty, label != thisDevice?.label else { return }
        hub.send(encodeRename(label: label))
    }

    func remove(_ device: DeviceInfo) {
        hub.send(encodeRemove(deviceID: device.id))
    }

    func reconnect() {
        hub.reconnectNow()
    }

    func setLaunchAtLogin(_ on: Bool) {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
        } catch {
            NSLog("LiteBridge: login item %@ failed: %@", on ? "register" : "unregister", error.localizedDescription)
        }
        loginItemStatus = SMAppService.mainApp.status
    }

    func refreshPermissions() {
        loginItemStatus = SMAppService.mainApp.status
        accessibilityTrusted = InputCapture.trusted
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let status = settings.authorizationStatus
            NSLog("LiteBridge: notification authorization %d", status.rawValue)
            Task { @MainActor in self.notificationStatus = status }
        }
    }

    static var defaultName: String { Host.current().localizedName ?? "Mac" }

    /// Launch at login is on by default; after the first launch the user's choice stands.
    private func registerLoginItemOnFirstLaunch() {
        let key = "loginItemConfigured"
        guard !UserDefaults.standard.bool(forKey: key), Bundle.main.bundleIdentifier?.hasSuffix(".dev") == false else { return }
        UserDefaults.standard.set(true, forKey: key)
        if SMAppService.mainApp.status != .enabled { setLaunchAtLogin(true) }
    }

    private func handle(_ frame: InboundFrame) {
        switch frame {
        case .hello(_, _, _, let devices):
            self.devices = devices
        case .deviceJoined(let device):
            notify("New device connected", "\(device.label) joined the hub. Remove it in Settings if you don’t recognize it.")
        case .clipText(let clip):
            clipboard.apply(clip, senderLabel: label(of: clip.from))
        case .otp(let otp):
            clipboard.apply(otp, senderLabel: label(of: otp.from))
        case .fileOffer(let offer):
            clipboard.apply(offer, senderLabel: label(of: offer.from))
        case .controlMode(true, let target, _, _, let offer?):
            guard controlling?.id == target, udpInput, let host = link?.address.base.host else { return }
            capture.udpMoves?.close()
            capture.udpMoves = UdpMoves(host: host, port: offer.port, tokenBase64: offer.token)
        case .controlMode(let active, let target, _, let reason, _):
            // Switching phones ends the old route with "switched", which may arrive after switching back.
            if !active, controlling?.id == target, reason != "switched" {
                NSLog("LiteBridge: hub ended control (%@)", reason ?? "")
                endControl(tellHub: false)
            }
        }
    }

    private func label(of deviceID: String?) -> String {
        devices.first { $0.id == deviceID }?.label ?? deviceID ?? "Another device"
    }

    private func notify(_ title: String, _ body: String) {
        FileHandle.standardError.write(Data("\(title): \(body)\n".utf8))
        guard features.notifications else { return }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)) { error in
            if let error { NSLog("LiteBridge: notification failed: %@", error.localizedDescription) }
        }
    }
}

enum EnrollInputError: LocalizedError {
    case address
    var errorDescription: String? { "Invalid hub address. Try 100.101.102.103 or hub.tailnet.ts.net." }
}
