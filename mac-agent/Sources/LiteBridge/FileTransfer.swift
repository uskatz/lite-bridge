import AppKit
import LiteBridgeCore
import UniformTypeIdentifiers

/// A file ready to upload, already on disk in the cache.
struct PreparedFile: Sendable {
    let url: URL
    let filename: String
    let mimeType: String
    let size: Int64
    let sha256: String
}

enum TransferError: LocalizedError {
    case tooLarge(Int64)
    case http(Int)
    case hashMismatch

    var errorDescription: String? {
        switch self {
        case .tooLarge(let size): "Files over 50 MB can’t be sent (\(ByteCountFormatter.string(fromByteCount: size, countStyle: .file)))"
        case .http(let status): "Hub response \(status)"
        case .hashMismatch: "File checksum mismatch"
        }
    }
}

/// Disk side of file sync: the cache folder, hashing, HTTP transfers and saving received files. Nothing here touches the pasteboard.
enum FileTransfer {
    static let cacheRoot = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("LiteBridge", isDirectory: true)

    static func newSlot() throws -> URL {
        let slot = cacheRoot.appendingPathComponent(UUID().uuidString.lowercased(), isDirectory: true)
        try FileManager.default.createDirectory(at: slot, withIntermediateDirectories: true)
        return slot
    }

    /// Files a peer sent with its share menu, other than images, are kept in ~/Downloads/LiteBridge.
    /// A name already taken there gets " 2", " 3" and so on.
    static func saveToDownloads(_ url: URL) throws -> URL {
        let folder = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask)[0].appendingPathComponent("LiteBridge", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let base = url.deletingPathExtension().lastPathComponent, ext = url.pathExtension
        var target = folder.appendingPathComponent(url.lastPathComponent)
        var n = 2
        while FileManager.default.fileExists(atPath: target.path) {
            target = folder.appendingPathComponent(ext.isEmpty ? "\(base) \(n)" : "\(base) \(n).\(ext)")
            n += 1
        }
        try FileManager.default.moveItem(at: url, to: target)
        return target
    }

    static func prepare(png: Data) throws -> PreparedFile {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        let url = try newSlot().appendingPathComponent("Image-\(formatter.string(from: Date())).png")
        try png.write(to: url)
        return try describe(url)
    }

    static func describe(_ url: URL) throws -> PreparedFile {
        let size = Int64(try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0)
        guard size <= maxFileBytes else { throw TransferError.tooLarge(size) }
        let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
        // APFS hands names back decomposed (NFD); peers compare and display composed Korean.
        let filename = url.lastPathComponent.precomposedStringWithCanonicalMapping
        return PreparedFile(url: url, filename: filename, mimeType: mime, size: size, sha256: try sha256(fileAt: url))
    }

    static func upload(_ file: PreparedFile, as id: String, request: URLRequest, session: URLSession) async throws {
        var request = request
        request.httpMethod = "POST"
        let (_, response) = try await session.upload(for: request, fromFile: file.url)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard status == 200 else { throw TransferError.http(status) }
    }

    /// Downloads into a fresh cache slot under the sanitized name and checks the hash.
    static func download(_ offer: FileOffer, request: URLRequest, session: URLSession) async throws -> URL {
        let (temporary, response) = try await session.download(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard status == 200 else { throw TransferError.http(status) }
        let destination = try newSlot().appendingPathComponent(offer.safeFilename)
        try FileManager.default.moveItem(at: temporary, to: destination)
        guard try sha256(fileAt: destination) == offer.sha256 else {
            try? FileManager.default.removeItem(at: destination)
            throw TransferError.hashMismatch
        }
        return destination
    }

    /// Drops cache slots older than 24 hours, then the oldest ones until the cache fits in 500 MB.
    static func prune(now: Date = Date()) {
        let keys: Set<URLResourceKey> = [.contentModificationDateKey, .totalFileAllocatedSizeKey]
        guard let slots = try? FileManager.default.contentsOfDirectory(at: cacheRoot, includingPropertiesForKeys: Array(keys)) else { return }
        var live: [(url: URL, date: Date, size: Int)] = []
        for slot in slots {
            let date = (try? slot.resourceValues(forKeys: keys).contentModificationDate) ?? .distantPast
            if now.timeIntervalSince(date) > 24 * 3600 {
                try? FileManager.default.removeItem(at: slot)
                continue
            }
            let size = (FileManager.default.enumerator(at: slot, includingPropertiesForKeys: Array(keys))?.allObjects as? [URL] ?? [])
                .reduce(0) { $0 + ((try? $1.resourceValues(forKeys: keys).totalFileAllocatedSize) ?? 0) }
            live.append((slot, date, size))
        }
        var total = live.reduce(0) { $0 + $1.size }
        for slot in live.sorted(by: { $0.date < $1.date }) where total > 500 * 1024 * 1024 {
            try? FileManager.default.removeItem(at: slot.url)
            total -= slot.size
        }
    }
}
