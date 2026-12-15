import Foundation

/// A dotted release version such as 0.3.1, compared number by number. A leading "v" is ignored.
public struct AppVersion: Comparable, CustomStringConvertible, Sendable {
    public let parts: [Int]

    public init?(_ text: String) {
        let trimmed = text.hasPrefix("v") ? String(text.dropFirst()) : text
        let parts = trimmed.split(separator: ".", omittingEmptySubsequences: false).map { Int($0) }
        guard !parts.isEmpty, parts.allSatisfy({ $0 != nil }) else { return nil }
        self.parts = parts.compactMap { $0 }
    }

    public static func < (a: AppVersion, b: AppVersion) -> Bool {
        for index in 0..<max(a.parts.count, b.parts.count) {
            let x = index < a.parts.count ? a.parts[index] : 0
            let y = index < b.parts.count ? b.parts[index] : 0
            if x != y { return x < y }
        }
        return false
    }

    public static func == (a: AppVersion, b: AppVersion) -> Bool { !(a < b) && !(b < a) }

    public var description: String { parts.map(String.init).joined(separator: ".") }
}

/// A newer release than the running app, with the file this platform installs.
public struct AvailableUpdate: Equatable, Sendable {
    public let version: AppVersion
    public let notes: String
    public let page: URL
    public let download: URL
    public let size: Int64

    public init(version: AppVersion, notes: String, page: URL, download: URL, size: Int64) {
        self.version = version
        self.notes = notes
        self.page = page
        self.download = download
        self.size = size
    }

    public static func == (a: AvailableUpdate, b: AvailableUpdate) -> Bool { a.version == b.version && a.download == b.download }

    /// The first line of the release notes as plain text: Markdown links keep their words, emphasis goes.
    public var summary: String? {
        let line = notes.split(separator: "\n").first { !$0.trimmingCharacters(in: .whitespaces).isEmpty }.map(String.init)
        return line?.replacing(/\[([^\]]+)\]\([^)]*\)/) { $0.1 }.replacingOccurrences(of: "**", with: "")
    }
}

public enum Releases {
    /// GitHub's latest published release; drafts and prereleases never show here.
    public static let latestURL = URL(string: "https://api.github.com/repos/uskatz/lite-bridge/releases/latest")!

    /// Reads GitHub's latest-release JSON. Returns nil when it is not newer than `current` or has no
    /// file ending in `fileExtension` (".dmg" for the Mac).
    public static func update(fromLatest json: Data, current: AppVersion, fileExtension: String) -> AvailableUpdate? {
        struct Asset: Decodable { let name: String; let browser_download_url: URL; let size: Int64 }
        struct Release: Decodable { let tag_name: String; let html_url: URL; let body: String?; let assets: [Asset] }
        guard let release = try? JSONDecoder().decode(Release.self, from: json),
              let version = AppVersion(release.tag_name), current < version,
              let asset = release.assets.first(where: { $0.name.hasSuffix(fileExtension) }),
              asset.browser_download_url.host == "github.com" else { return nil }
        return AvailableUpdate(version: version, notes: release.body ?? "", page: release.html_url, download: asset.browser_download_url, size: asset.size)
    }
}
