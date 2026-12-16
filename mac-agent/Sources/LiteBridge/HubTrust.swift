import CryptoKit
import Foundation
import LiteBridgeCore
import os

/// Trusts exactly one certificate: the hub's self-signed leaf, named by the SHA-256 of its DER bytes.
/// With no pin yet (during enrollment) it accepts what it sees and remembers it: trust on first use.
final class HubTrust: NSObject, URLSessionDelegate, Sendable {
    let pinned: String?
    /// Called when the hub presents another certificate. A WebSocket task whose challenge is cancelled
    /// never reports the failure to `receive`, so the client learns it here.
    private let onReject: @Sendable () -> Void
    private let seen = OSAllocatedUnfairLock<String?>(initialState: nil)

    init(pinned: String?, onReject: @escaping @Sendable () -> Void = {}) {
        self.pinned = pinned
        self.onReject = onReject
    }

    /// The fingerprint of the last certificate the hub presented.
    var seenFingerprint: String? { seen.withLock { $0 } }

    func session() -> URLSession {
        URLSession(configuration: .ephemeral, delegate: self, delegateQueue: nil)
    }

    func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping @Sendable (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust,
              let leaf = (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first
        else { return completionHandler(.performDefaultHandling, nil) }
        let fingerprint = SHA256.hash(data: SecCertificateCopyData(leaf) as Data).map { String(format: "%02x", $0) }.joined()
        seen.withLock { $0 = fingerprint }
        guard pinned == nil || pinned == fingerprint else {
            completionHandler(.cancelAuthenticationChallenge, nil)
            return onReject()
        }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }
}

enum EnrollError: LocalizedError {
    case closed
    case outdated(hub: Int)
    case http(Int)
    case unreachable(String)

    var errorDescription: String? {
        switch self {
        case .closed: "Device not approved. Connect again and approve on the Windows PC or Mac running the hub."
        case .outdated(let hub): "Hub protocol \(hub) differs from app protocol \(protocolVersion). Update both."
        case .http(let status): "Registration denied (HTTP \(status))."
        case .unreachable(let reason): "Cannot reach the hub. Check Tailscale on both devices, the address and the host firewall.\n\(reason)"
        }
    }
}

/// Asks the hub for a device token. The hub picks the device id and the token; the user never sees either.
func enroll(at address: HubAddress, label: String) async throws -> HubLink {
    struct Body: Encodable { let label: String; let platform = "mac" }
    struct Reply: Decodable { let `protocol`: Int; let deviceId: String; let token: String }

    let trust = HubTrust(pinned: nil)
    let session = trust.session()
    defer { session.finishTasksAndInvalidate() }
    var request = URLRequest(url: address.url("v1/enroll"), timeoutInterval: 75)
    request.httpMethod = "POST"
    request.setValue("application/json", forHTTPHeaderField: "Content-Type")
    request.httpBody = try JSONEncoder().encode(Body(label: label))

    let data: Data, response: URLResponse
    do {
        (data, response) = try await session.data(for: request)
    } catch {
        throw EnrollError.unreachable(error.localizedDescription)
    }
    switch (response as? HTTPURLResponse)?.statusCode ?? 0 {
    case 200: break
    case 403: throw EnrollError.closed
    case 404: throw EnrollError.outdated(hub: 1)
    case let status: throw EnrollError.http(status)
    }
    let reply = try JSONDecoder().decode(Reply.self, from: data)
    guard reply.protocol == protocolVersion else { throw EnrollError.outdated(hub: reply.protocol) }
    guard let fingerprint = trust.seenFingerprint else { throw EnrollError.unreachable("No TLS certificate received") }
    return HubLink(address: address, fingerprint: fingerprint, deviceID: reply.deviceId, token: reply.token)
}
