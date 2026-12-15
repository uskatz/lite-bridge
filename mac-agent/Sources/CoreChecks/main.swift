// Xcode is not installed here, so XCTest and swift-testing are unavailable. Run with `swift run CoreChecks`.
import Foundation
import LiteBridgeCore

var failures = 0
@MainActor func check(_ condition: Bool, _ message: String, line: Int = #line) {
    if !condition { failures += 1; print("FAIL line \(line): \(message)") }
}

let relayed = #"{"type":"CLIP_TEXT","id":"1","sha256":"x","text":"안녕","ts":5,"from":"fold8"}"#
if case .clipText(let clip) = InboundFrame.parse(Data(relayed.utf8)) {
    check(clip.text == "안녕" && clip.from == "fold8", "relayed CLIP_TEXT keeps text and sender")
} else {
    check(false, "relayed CLIP_TEXT parses")
}

for code in ["123", "123456789", "12a456"] {
    check(InboundFrame.parse(Data(#"{"type":"OTP_DETECTED","code":"\#(code)","ts":1}"#.utf8)) == nil, "OTP \(code) rejected")
}
check(InboundFrame.parse(Data(#"{"type":"OTP_DETECTED","code":"482910","sourceApp":"sms","ts":1}"#.utf8)) != nil, "6-digit OTP accepted")

let clip = ClipText(text: "hello")
check(clip.sha256 == "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824", "sha256 of text")
check(InboundFrame.parse(Data(encodeClipText(clip).utf8)) == .clipText(clip), "encoded CLIP_TEXT round trips")
check(InboundFrame.parse(Data(#"{"type":"CLIP_TEXT","id":"1","sha256":"x","text":"\#(String(repeating: "a", count: maxTextBytes + 1))","ts":1}"#.utf8)) == nil, "oversized text rejected")

var lastSynced = LastSyncedClip(window: 600)
let t0 = Date(timeIntervalSince1970: 1000)
check(!lastSynced.isSame("abc", at: t0), "nothing synced yet")
lastSynced.note("abc", at: t0)
check(lastSynced.isSame("abc", at: t0.addingTimeInterval(300)), "same value written back minutes later is not sent again")
check(!lastSynced.isSame("other", at: t0.addingTimeInterval(1)), "a new value goes out")
check(!lastSynced.isSame("abc", at: t0.addingTimeInterval(601)), "same value goes out again after the window")
lastSynced.note("other", at: t0.addingTimeInterval(2))
check(!lastSynced.isSame("abc", at: t0.addingTimeInterval(3)), "earlier value goes out again once another one synced")
lastSynced.forget()
check(!lastSynced.isSame("other", at: t0.addingTimeInterval(3)), "forgotten value goes out again")

let offerJSON = #"{"type":"CLIP_FILE_OFFER","id":"660e8400-e29b-41d4-a716-446655440111","sha256":"ab","filename":"../../.ssh/id_rsa","mimeType":"text/plain","size":12,"ts":1,"from":"fold8"}"#
if case .fileOffer(let offer) = InboundFrame.parse(Data(offerJSON.utf8)) {
    check(offer.safeFilename == "id_rsa", "path components stripped from peer filename, got \(offer.safeFilename)")
    check(offer.from == "fold8", "offer keeps sender")
} else {
    check(false, "file offer parses")
}
for (name, expected) in [("..", "file-660e8400"), (".bashrc", "file-660e8400"), ("사진 1.png", "사진 1.png"), ("a\\b\\c.pdf", "c.pdf")] {
    let offer = FileOffer(id: "660e8400-e29b-41d4-a716-446655440111", sha256: "x", filename: name, mimeType: "x", size: 1)
    check(offer.safeFilename == expected, "safeFilename(\(name)) = \(offer.safeFilename)")
}
check(InboundFrame.parse(Data(#"{"type":"CLIP_FILE_OFFER","id":"../x","sha256":"a","filename":"a","mimeType":"a","size":1,"ts":1}"#.utf8)) == nil, "offer with non-UUID id rejected")
check(InboundFrame.parse(Data(#"{"type":"CLIP_FILE_OFFER","id":"660e8400-e29b-41d4-a716-446655440111","sha256":"a","filename":"a","mimeType":"a","size":52428801,"ts":1}"#.utf8)) == nil, "offer over 50 MB rejected")
let roundTrip = FileOffer(sha256: "s", filename: "a.pdf", mimeType: "application/pdf", size: 3)
check(InboundFrame.parse(Data(encodeFileOffer(roundTrip).utf8)) == .fileOffer(roundTrip), "encoded offer round trips")

let hello = #"{"type":"HELLO","protocol":2,"deviceId":"mac","peers":[{"id":"fold8","label":"Fold8","platform":"android"}],"devices":[{"id":"mac","label":"Mac","platform":"mac","online":true},{"id":"fold8","label":"Fold8","platform":"android","online":true}],"idleTimeout":360}"#
if case .hello(let version, let id, let peers, let devices) = InboundFrame.parse(Data(hello.utf8)) {
    check(version == 2 && id == "mac" && peers.count == 1 && devices.count == 2 && devices[1].online, "HELLO carries protocol and devices")
} else {
    check(false, "HELLO parses")
}
if case .hello(let version, _, _, let devices) = InboundFrame.parse(Data(#"{"type":"HELLO","deviceId":"mac","peers":[]}"#.utf8)) {
    check(version == 1 && devices.isEmpty, "v1 HELLO reads as protocol 1")
} else {
    check(false, "v1 HELLO parses")
}
check(InboundFrame.parse(Data(#"{"type":"DEVICE_JOINED","device":{"id":"tab","label":"Tab","platform":"android"}}"#.utf8)) == .deviceJoined(Peer(id: "tab", label: "Tab", platform: "android")), "DEVICE_JOINED parses")

for (text, expected) in [
    ("100.64.0.1", "https://100.64.0.1:18420"),
    ("ws://100.64.0.1:18420", "https://100.64.0.1:18420"),
    ("https://hub.tail1.ts.net:443/v1/ws", "https://hub.tail1.ts.net:443"),
    (" mac.tail1.ts.net ", "https://mac.tail1.ts.net:18420"),
] {
    check(HubAddress(text)?.base.absoluteString == expected, "HubAddress(\(text)) = \(HubAddress(text)?.base.absoluteString ?? "nil")")
}
check(HubAddress("100.64.0.1")?.webSocket.absoluteString == "wss://100.64.0.1:18420/v1/ws", "websocket URL")
check(HubAddress("") == nil && HubAddress("ftp://x") == nil, "bad addresses rejected")

// Input packets: big-endian, fixed length, as docs/protocol.md lays them out.
check(InputPacket.mouseMove(dx: -2, dy: 300) == Data([0x01, 0xFF, 0xFE, 0x01, 0x2C]), "mouse move encoding")
check(InputPacket.mouseMove(dx: 40000, dy: 0) == Data([0x01, 0x7F, 0xFF, 0, 0]), "mouse move clamps to Int16")
check(InputPacket.mouseButton(2, down: true) == Data([0x02, 2, 1]), "button encoding")
check(InputPacket.scroll(horizontal: 1, vertical: -1) == Data([0x03, 0, 1, 0xFF, 0xFF]), "scroll encoding")
check(InputPacket.key(usage: 0x04, modifiers: 0x01, down: false) == Data([0x04, 0, 0x04, 0x01, 0]), "key encoding")
check(KeyMap.usage(forKeyCode: 0x00) == 0x04 && KeyMap.usage(forKeyCode: 0x24) == 0x28, "A and Return map to HID")
check(KeyMap.modifiers(command: true, shift: false, option: true, control: true) == 0x0D, "Cmd→Ctrl, Opt→Alt, Ctrl→Meta")
check(KeyMap.name(forKeyCode: 0x4F) == "F18" && KeyMap.name(forKeyCode: 0x36) == "Right Command", "language key names")
check(KeyMap.deviceMask(forKeyCode: 0x36) == 0x10 && KeyMap.deviceMask(forKeyCode: 0x4F) == nil, "right Command has its own flag bit")
check(Shortcut.standard.display == "⌃⌥⌘L", "default shortcut shows as ⌃⌥⌘L")
check(!Shortcut(keyCode: 0x00, key: "A", shift: true).isUsable && Shortcut(keyCode: 0x50, key: "F19").isUsable, "plain keys are not shortcuts, function keys are")

let ended = #"{"type":"CONTROL_MODE","active":false,"target":"fold8","from":"fold8","reason":"target_disconnected"}"#
check(InboundFrame.parse(Data(ended.utf8)) == .controlMode(active: false, target: "fold8", from: "fold8", reason: "target_disconnected", udp: nil), "CONTROL_MODE parses")
let begun = #"{"type":"CONTROL_MODE","active":true,"target":"fold8","from":"fold8","udp":{"token":"AAAA","port":18420}}"#
if case .controlMode(true, _, _, _, let udp?) = InboundFrame.parse(Data(begun.utf8)) {
    check(udp.port == 18420 && udp.token == "AAAA", "CONTROL_MODE carries the UDP offer")
} else {
    check(false, "CONTROL_MODE with udp parses")
}
check(InputPacket.mouseTotal(seq: 1, x: -1, y: 2) == Data([0x11, 0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 2]), "mouse total encoding")
check(encodeControl(active: true, target: "fold8").contains(#""type":"CONTROL_MODE""#), "CONTROL_MODE encodes")

check(InputPacket.phoneKey(187) == Data([0x05, 0, 187]), "phone key encoding")
let ctrlH = PhoneAction.defaults[.home]!
check(ctrlH.matches(keyCode: 0x04, command: false, option: false, control: true, shift: false), "⌃H matches home")
check(!ctrlH.matches(keyCode: 0x04, command: false, option: false, control: true, shift: true), "⌃⇧H is not home")
check(PhoneAction.defaults.values.allSatisfy(\.isUsable), "default phone shortcuts are usable")
check(Set(PhoneAction.defaults.values.map { $0.display }).count == PhoneAction.defaults.count, "default phone shortcuts are distinct")
check(PhoneAction.defaults.values.allSatisfy { !$0.sameKeys(as: .standard) }, "no phone shortcut collides with the toggle")
check(PhoneAction.defaults[.recents]!.display == "⌃⇥" && KeyMap.keyLabel(forKeyCode: 0x7C) == "→" && KeyMap.keyLabel(forKeyCode: 0x00) == nil, "special keys get symbols")
let actionsJSON = try! JSONEncoder().encode(PhoneAction.defaults)
check(String(decoding: actionsJSON, as: UTF8.self).contains(#""home":"#), "bindings save keyed by action name")
check(try! JSONDecoder().decode([PhoneAction: Shortcut].self, from: actionsJSON) == PhoneAction.defaults, "bindings round trip")

let mac = DeviceInfo(id: "mac", label: "Mac", platform: "mac", online: true)
let fold = DeviceInfo(id: "fold", label: "Fold", platform: "android", online: true)
let tab = DeviceInfo(id: "tab", label: "Tab", platform: "android", online: true)
let old = DeviceInfo(id: "old", label: "Old", platform: "android", online: false)
check(controlTarget(among: [mac, fold, tab], preferred: nil)?.id == "fold", "no choice: first phone online")
check(controlTarget(among: [mac, fold, tab], preferred: "tab")?.id == "tab", "chosen phone online: that phone")
check(controlTarget(among: [mac, old, tab], preferred: "old")?.id == "tab", "chosen phone offline: first phone online")
check(controlTarget(among: [mac, old], preferred: "old") == nil && controlTarget(among: [], preferred: "x") == nil, "no phone online: none")
check(nextControlTarget(after: "fold", among: [mac, fold, old, tab])?.id == "tab", "next skips offline phones")
check(nextControlTarget(after: "tab", among: [mac, fold, old, tab])?.id == "fold", "next wraps around")
check(nextControlTarget(after: "fold", among: [mac, fold, old]) == nil, "no other phone online: no next")

check(AppVersion("v0.3.1")! < AppVersion("0.4.0")! && AppVersion("0.10.0")! > AppVersion("0.9.9")!, "versions compare by number")
check(AppVersion("0.3")! == AppVersion("0.3.0")! && AppVersion("dev") == nil && AppVersion("1..2") == nil, "short and bad versions")
let latest = Data(#"{"tag_name":"v0.4.0","html_url":"https://github.com/uskatz/lite-bridge/releases/tag/v0.4.0","body":"notes","assets":[{"name":"LiteBridge-0.4.0.apk","browser_download_url":"https://github.com/uskatz/lite-bridge/releases/download/v0.4.0/LiteBridge-0.4.0.apk","size":10},{"name":"LiteBridge-0.4.0.dmg","browser_download_url":"https://github.com/uskatz/lite-bridge/releases/download/v0.4.0/LiteBridge-0.4.0.dmg","size":20}]}"#.utf8)
let update = Releases.update(fromLatest: latest, current: AppVersion("0.3.1")!, fileExtension: ".dmg")
check(update?.version.description == "0.4.0" && update?.size == 20 && update?.download.lastPathComponent == "LiteBridge-0.4.0.dmg", "newer release picks the dmg")
check(AvailableUpdate(version: AppVersion("1")!, notes: "\n**New features.** See [README](https://x/y) for installation.\nSecond", page: Releases.latestURL, download: Releases.latestURL, size: 1).summary == "New features. See README for installation.", "summary is the first line as plain text")
check(Releases.update(fromLatest: latest, current: AppVersion("0.4.0")!, fileExtension: ".dmg") == nil, "same version is no update")
check(Releases.update(fromLatest: latest, current: AppVersion("0.3.1")!, fileExtension: ".zip") == nil, "no matching file is no update")
let elsewhere = Data(String(decoding: latest, as: UTF8.self).replacingOccurrences(of: "https://github.com/uskatz/lite-bridge/releases/download", with: "https://evil.example").utf8)
check(Releases.update(fromLatest: elsewhere, current: AppVersion("0.3.1")!, fileExtension: ".dmg") == nil, "downloads only from github.com")

print(failures == 0 ? "all core checks passed" : "\(failures) check(s) failed")
exit(failures == 0 ? 0 : 1)
