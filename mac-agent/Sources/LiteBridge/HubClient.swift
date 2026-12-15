import Foundation
import LiteBridgeCore
import Network

/// Keeps one WebSocket to the hub open, reconnecting with backoff (1, 2, 4, 8, 15 s).
/// Stops for good when retrying cannot help: the device was removed, the hub is another version,
/// or the hub's certificate is not the one pinned at enrollment.
@MainActor
final class HubClient {
    enum State: Equatable {
        case notConfigured
        case connecting
        case connected(peers: [Peer])
        case waiting(reason: String)
        case stopped(Stop)
    }

    enum Stop: Equatable {
        case removed
        case outdated(hub: Int)
        case wrongCertificate

        var message: String {
            switch self {
            case .removed: "This device was removed from the hub"
            case .outdated(let hub): "Hub protocol \(hub) is incompatible. Update required."
            case .wrongCertificate: "The hub certificate has changed since registration."
            }
        }
    }

    var onState: (State) -> Void = { _ in }
    var onFrame: (InboundFrame) -> Void = { _ in }
    /// Binary input packets coming back from a device this Mac controls (probe echoes).
    var onBinary: (Data) -> Void = { _ in }
    private(set) var state: State = .notConfigured { didSet { onState(state) } }

    /// Also carries file uploads and downloads, so they get the same certificate pin.
    private(set) var session = URLSession(configuration: .ephemeral)
    private var link: HubLink?
    private var task: URLSessionWebSocketTask?
    private var generation = 0
    private var backoff: TimeInterval = 1
    private var retryTimer: Timer?
    private var pingTimer: Timer?
    private let pathMonitor = NWPathMonitor()

    init() {
        pathMonitor.pathUpdateHandler = { [weak self] path in
            Task { @MainActor in self?.networkChanged(path) }
        }
        pathMonitor.start(queue: .main)
    }

    /// The monitor reports the current path once at start; only later changes (Wi-Fi to
    /// cellular, Tailscale up) can strand the socket, so only those reconnect.
    private var lastInterfaces: [String]?
    private func networkChanged(_ path: NWPath) {
        let interfaces = path.status == .satisfied ? path.availableInterfaces.map(\.name) : []
        defer { lastInterfaces = interfaces }
        guard let lastInterfaces, !interfaces.isEmpty, interfaces != lastInterfaces else { return }
        NSLog("LiteBridge: network changed %@ -> %@, reconnecting", lastInterfaces, interfaces)
        reconnectNow()
    }

    func configure(_ link: HubLink?) {
        teardown()
        session.invalidateAndCancel()
        self.link = link
        guard let link else {
            session = URLSession(configuration: .ephemeral)
            state = .notConfigured
            return
        }
        session = HubTrust(pinned: link.fingerprint) { [weak self] in
            Task { @MainActor in self?.stop(.wrongCertificate) }
        }.session()
        state = .connecting
        reconnectNow()
    }

    func reconnectNow() {
        guard link != nil else { return }
        if case .stopped = state { return }
        backoff = 1
        connect()
    }

    /// An authenticated HTTP request to the hub that the socket talks to, e.g. `/v1/files/<id>`.
    func request(path: String) -> URLRequest? {
        guard let link else { return nil }
        var request = URLRequest(url: link.address.url(path))
        request.setValue("Bearer \(link.token)", forHTTPHeaderField: "Authorization")
        return request
    }

    /// `sent` runs on the main actor once the frame is written, or right away when there is no connection.
    func send(_ text: String, sent: @escaping @MainActor () -> Void = {}) {
        guard case .connected = state, let task else { return sent() }
        task.send(.string(text)) { _ in Task { @MainActor in sent() } }
    }

    /// Input packets for the device this Mac controls; dropped while disconnected.
    func sendBinary(_ data: Data) {
        guard case .connected = state, let task else { return }
        task.send(.data(data)) { _ in }
    }

    private func connect() {
        guard let link else { return }
        teardown()
        generation += 1
        let current = generation
        var request = URLRequest(url: link.address.webSocket)
        request.setValue("Bearer \(link.token)", forHTTPHeaderField: "Authorization")
        let task = session.webSocketTask(with: request)
        task.maximumMessageSize = 1024 * 1024
        self.task = task
        state = .connecting
        task.resume()
        receive(task, generation: current)
        pingTimer = Timer.scheduledTimer(withTimeInterval: 60, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.ping(generation: current) }
        }
    }

    private func receive(_ task: URLSessionWebSocketTask, generation current: Int) {
        task.receive { [weak self] result in
            Task { @MainActor in
                guard let self, current == self.generation else { return }
                switch result {
                case .success(.string(let text)):
                    self.handle(Data(text.utf8))
                    self.receive(task, generation: current)
                case .success(.data(let data)):
                    self.onBinary(data)
                    self.receive(task, generation: current)
                case .success:
                    self.receive(task, generation: current)
                case .failure(let error):
                    if (task.response as? HTTPURLResponse)?.statusCode == 401 || task.closeCode.rawValue == 4401 {
                        self.stop(.removed)
                    } else {
                        self.scheduleRetry(reason: error.localizedDescription)
                    }
                }
            }
        }
    }

    private func handle(_ data: Data) {
        guard let frame = InboundFrame.parse(data) else { return }
        if case .hello(let version, _, let peers, _) = frame {
            guard version == protocolVersion else { return stop(.outdated(hub: version)) }
            backoff = 1
            state = .connected(peers: peers)
        }
        onFrame(frame)
    }

    private func ping(generation current: Int) {
        task?.sendPing { [weak self] error in
            guard let error else { return }
            Task { @MainActor in
                guard let self, current == self.generation else { return }
                self.scheduleRetry(reason: error.localizedDescription)
            }
        }
    }

    private func scheduleRetry(reason: String) {
        teardown()
        state = .waiting(reason: reason)
        let delay = backoff
        backoff = min(backoff * 2, 15)
        retryTimer = Timer.scheduledTimer(withTimeInterval: delay, repeats: false) { [weak self] _ in
            Task { @MainActor in self?.connect() }
        }
    }

    private func teardown() {
        generation += 1
        retryTimer?.invalidate()
        pingTimer?.invalidate()
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
    }

    private func stop(_ reason: Stop) {
        teardown()
        state = .stopped(reason)
    }
}
