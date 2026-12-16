import AppKit
import Foundation
import Observation

struct HubEvent: Decodable, Sendable {
    var type: String
    var id: String?
    var label: String?
    var platform: String?
    var ip: String?
    var address: String?
    var message: String?
    var accepted: Bool?
}

@MainActor @Observable
final class Hosting {
    static let shared = Hosting()
    var role = UserDefaults.standard.string(forKey: "desktopRole") ?? ""
    var address = ""
    var message = ""
    var request: HubEvent?
    @ObservationIgnored var showRequest: (() -> Void)?
    @ObservationIgnored private var process: Process?
    @ObservationIgnored private var commands: Pipe?
    @ObservationIgnored private var activity: NSObjectProtocol?
    @ObservationIgnored private var generation = UUID()

    func choose(_ value: String) {
        stop()
        role = value
        UserDefaults.standard.set(value, forKey: "desktopRole")
        if value == "host" { start() }
    }

    func stop() {
        generation = UUID()
        try? commands?.fileHandleForWriting.close()
        commands = nil
        if let process, process.isRunning { process.terminate() }
        process = nil
        request = nil
        address = ""
        message = ""
        if let activity { ProcessInfo.processInfo.endActivity(activity) }
        activity = nil
    }

    func start() {
        stop()
        guard let dir = Bundle.main.executableURL?.deletingLastPathComponent() else { return }
        let worker = Process()
        worker.executableURL = dir.appendingPathComponent("LiteBridgeEngine")
        guard let source = Bundle.main.url(forResource: "DesktopHub", withExtension: "js") else {
            message = "Missing hub resources. Reinstall LiteBridge."
            return
        }
        worker.currentDirectoryURL = source.deletingLastPathComponent()
        worker.environment = ["HOME": FileManager.default.homeDirectoryForCurrentUser.path, "PATH": "/usr/bin:/bin"]
        worker.arguments = ["--no-env-file", source.path]
        let output = Pipe()
        let input = Pipe()
        worker.standardOutput = output
        worker.standardInput = input
        worker.standardError = FileHandle.nullDevice
        message = "Starting the hub…"
        let token = generation
        do {
            try worker.run()
            process = worker
            commands = input
            activity = ProcessInfo.processInfo.beginActivity(options: [.idleSystemSleepDisabled], reason: "Hosting LiteBridge")
            Task { [weak self] in
                do {
                    for try await line in output.fileHandleForReading.bytes.lines {
                        guard let self, token == self.generation else { return }
                        if let event = try? JSONDecoder().decode(HubEvent.self, from: Data(line.utf8)) {
                            self.receive(event)
                        }
                    }
                } catch {}
                if let self, self.generation == token {
                    self.stop()
                    self.message = "Hub stopped. Choose Retry to restart."
                }
            }
        } catch { message = error.localizedDescription }
    }

    private func receive(_ event: HubEvent) {
        switch event.type {
        case "request":
            request = event
            showRequest?()
        case "closed":
            request = nil
            message = event.accepted == true ? "Device approved." : "Request declined or expired."
        case "ready":
            address = event.address ?? ""
            message = "Online · Enter this address on your other devices."
        case "status":
            address = ""
            message = event.message ?? ""
        default: break
        }
    }

    func decide(_ event: HubEvent, allow: Bool) {
        guard let id = event.id, request?.id == id, let commands else { return }
        do {
            var data = try JSONSerialization.data(withJSONObject: ["id": id, "allow": allow])
            data.append(10)
            try commands.fileHandleForWriting.write(contentsOf: data)
            request = nil
        } catch { message = "Could not respond. Retry pairing." }
    }
}
