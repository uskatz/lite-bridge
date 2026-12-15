import Foundation

/// Binary input packets the hub relays from a controller to the device it controls (docs/protocol.md).
/// Big-endian, fixed length. The phone turns them into reports of a virtual USB mouse and keyboard.
public enum InputPacket {
    public static func mouseMove(dx: Int, dy: Int) -> Data {
        packet(0x01) { $0.int16(dx); $0.int16(dy) }
    }

    /// Movement as running totals since control began, for the UDP path: a lost datagram heals with
    /// the next one, and the phone drops any with a sequence number it has already passed.
    public static func mouseTotal(seq: UInt32, x: Int32, y: Int32) -> Data {
        var data = Data([0x11])
        for value in [seq, UInt32(bitPattern: x), UInt32(bitPattern: y)] {
            withUnsafeBytes(of: value.bigEndian) { data.append(contentsOf: $0) }
        }
        return data
    }

    /// `button`: 1 left, 2 right, 3 middle.
    public static func mouseButton(_ button: UInt8, down: Bool) -> Data {
        packet(0x02) { $0.append(button); $0.append(down ? 1 : 0) }
    }

    /// Positive `vertical` scrolls up, positive `horizontal` scrolls right, in wheel steps.
    public static func scroll(horizontal: Int, vertical: Int) -> Data {
        packet(0x03) { $0.int16(horizontal); $0.int16(vertical) }
    }

    /// `usage` is a USB HID keyboard usage (0 for a change of modifiers only); `modifiers` is the HID modifier byte.
    public static func key(usage: UInt16, modifiers: UInt8, down: Bool) -> Data {
        packet(0x04) { $0.int16(Int(usage)); $0.append(modifiers); $0.append(down ? 1 : 0) }
    }

    /// An Android key (a `KeyEvent` keycode) the phone presses and releases itself, for keys a
    /// keyboard does not have: Home, Back, Recents, volume and the like.
    public static func phoneKey(_ androidKeyCode: UInt16) -> Data {
        packet(0x05) { $0.int16(Int(androidKeyCode)) }
    }

    private static func packet(_ type: UInt8, _ body: (inout Data) -> Void) -> Data {
        var data = Data([type])
        body(&data)
        return data
    }
}

private extension Data {
    mutating func int16(_ value: Int) {
        let clamped = UInt16(bitPattern: Int16(clamping: value))
        append(UInt8(clamped >> 8))
        append(UInt8(clamped & 0xFF))
    }
}

/// Mac keyboard to phone keyboard. Command becomes Ctrl so Mac shortcuts (⌘C, ⌘V, ⌘A, ⌘Z) do the
/// same thing on Android; Control becomes Meta for Android's system shortcuts.
public enum KeyMap {
    /// HID modifier bits: left Ctrl 0x01, left Shift 0x02, left Alt 0x04, left Meta 0x08.
    public static func modifiers(command: Bool, shift: Bool, option: Bool, control: Bool) -> UInt8 {
        (command ? 0x01 : 0) | (shift ? 0x02 : 0) | (option ? 0x04 : 0) | (control ? 0x08 : 0)
    }

    public static let leftShift: UInt8 = 0x02
    public static let space: UInt16 = 0x2C

    public static let capsLock: UInt16 = 0x39

    /// The device-specific bit a modifier key sets in an event's flags while it is down
    /// (left and right keys differ here), or nil for keys that are not modifiers.
    public static func deviceMask(forKeyCode code: UInt16) -> UInt64? { deviceMasks[code] }

    private static let deviceMasks: [UInt16: UInt64] = [
        0x3B: 0x01, 0x38: 0x02, 0x3C: 0x04, 0x37: 0x08, 0x36: 0x10, 0x3A: 0x20, 0x3D: 0x40, 0x3E: 0x2000,
    ]

    /// How the settings window names a key the user picked.
    public static func name(forKeyCode code: UInt16) -> String {
        if let name = names[code] ?? keyLabels[code] { return name }
        if let index = functionKeys.firstIndex(of: code) { return "F\(index + 1)" }
        return "Key code \(code)"
    }

    /// How a shortcut shows a key whose typed character is invisible or misleading, like Tab or ←.
    public static func keyLabel(forKeyCode code: UInt16) -> String? {
        if let label = keyLabels[code] { return label }
        return isFunctionKey(code) ? name(forKeyCode: code) : nil
    }

    private static let keyLabels: [UInt16: String] = [
        0x31: "Space", 0x30: "⇥", 0x33: "⌫", 0x75: "⌦", 0x24: "↩", 0x4C: "⌤", 0x35: "⎋",
        0x7B: "←", 0x7C: "→", 0x7D: "↓", 0x7E: "↑", 0x73: "↖", 0x77: "↘", 0x74: "⇞", 0x79: "⇟",
    ]

    private static let names: [UInt16: String] = [
        0x39: "Caps Lock", 0x68: "Korean/English",
        0x37: "Left Command", 0x36: "Right Command", 0x3A: "Left Option", 0x3D: "Right Option",
        0x3B: "Left Control", 0x3E: "Right Control", 0x38: "Left Shift", 0x3C: "Right Shift",
    ]

    public static func isFunctionKey(_ code: UInt16) -> Bool { functionKeys.contains(code) }

    private static let functionKeys: [UInt16] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A, 0x40, 0x4F, 0x50, 0x5A,
    ]

    /// Mac virtual key code to USB HID usage. Modifier keys are left out: they travel in the modifier byte.
    public static func usage(forKeyCode code: UInt16) -> UInt16? { table[code] }

    private static let table: [UInt16: UInt16] = [
        0x00: 0x04, 0x0B: 0x05, 0x08: 0x06, 0x02: 0x07, 0x0E: 0x08, 0x03: 0x09, 0x05: 0x0A, 0x04: 0x0B,
        0x22: 0x0C, 0x26: 0x0D, 0x28: 0x0E, 0x25: 0x0F, 0x2E: 0x10, 0x2D: 0x11, 0x1F: 0x12, 0x23: 0x13,
        0x0C: 0x14, 0x0F: 0x15, 0x01: 0x16, 0x11: 0x17, 0x20: 0x18, 0x09: 0x19, 0x0D: 0x1A, 0x07: 0x1B,
        0x10: 0x1C, 0x06: 0x1D,
        0x12: 0x1E, 0x13: 0x1F, 0x14: 0x20, 0x15: 0x21, 0x17: 0x22, 0x16: 0x23, 0x1A: 0x24, 0x1C: 0x25,
        0x19: 0x26, 0x1D: 0x27,
        0x24: 0x28, 0x35: 0x29, 0x33: 0x2A, 0x30: 0x2B, 0x31: 0x2C, 0x1B: 0x2D, 0x18: 0x2E, 0x21: 0x2F,
        0x1E: 0x30, 0x2A: 0x31, 0x29: 0x33, 0x27: 0x34, 0x32: 0x35, 0x2B: 0x36, 0x2F: 0x37, 0x2C: 0x38,
        0x0A: 0x64,
        0x7A: 0x3A, 0x78: 0x3B, 0x63: 0x3C, 0x76: 0x3D, 0x60: 0x3E, 0x61: 0x3F, 0x62: 0x40, 0x64: 0x41,
        0x65: 0x42, 0x6D: 0x43, 0x67: 0x44, 0x6F: 0x45,
        0x69: 0x68, 0x6B: 0x69, 0x71: 0x6A, 0x6A: 0x6B, 0x40: 0x6C, 0x4F: 0x6D, 0x50: 0x6E, 0x5A: 0x6F,
        0x72: 0x49, 0x73: 0x4A, 0x74: 0x4B, 0x75: 0x4C, 0x77: 0x4D, 0x79: 0x4E,
        0x7C: 0x4F, 0x7B: 0x50, 0x7D: 0x51, 0x7E: 0x52,
        0x47: 0x53, 0x4B: 0x54, 0x43: 0x55, 0x4E: 0x56, 0x45: 0x57, 0x4C: 0x58,
        0x53: 0x59, 0x54: 0x5A, 0x55: 0x5B, 0x56: 0x5C, 0x57: 0x5D, 0x58: 0x5E, 0x59: 0x5F, 0x5B: 0x60,
        0x5C: 0x61, 0x52: 0x62, 0x41: 0x63, 0x51: 0x67,
        0x4A: 0x7F, 0x48: 0x80, 0x49: 0x81,
    ]
}

/// A key with modifiers that starts and ends phone control, e.g. ⌃⌥⌘L.
public struct Shortcut: Codable, Equatable, Sendable {
    public var keyCode: UInt16
    /// The key as the keyboard labels it, e.g. "L" or "F19".
    public var key: String
    public var command = false
    public var option = false
    public var control = false
    public var shift = false

    public init(keyCode: UInt16, key: String, command: Bool = false, option: Bool = false, control: Bool = false, shift: Bool = false) {
        self.keyCode = keyCode
        self.key = key
        self.command = command
        self.option = option
        self.control = control
        self.shift = shift
    }

    public static let standard = Shortcut(keyCode: 0x25, key: "L", command: true, option: true, control: true)

    public var display: String {
        (control ? "⌃" : "") + (option ? "⌥" : "") + (shift ? "⇧" : "") + (command ? "⌘" : "") + key
    }

    /// Whether a key press with these modifiers is this shortcut.
    public func matches(keyCode: UInt16, command: Bool, option: Bool, control: Bool, shift: Bool) -> Bool {
        keyCode == self.keyCode && command == self.command && option == self.option
            && control == self.control && shift == self.shift
    }

    public func sameKeys(as other: Shortcut) -> Bool {
        other.matches(keyCode: keyCode, command: command, option: option, control: control, shift: shift)
    }

    /// A shortcut must not swallow ordinary typing: it needs a modifier other than Shift, or a function key.
    public var isUsable: Bool { command || option || control || KeyMap.isFunctionKey(keyCode) }
}

/// What a phone shortcut does while this Mac controls a phone.
public enum PhoneAction: String, CaseIterable, Codable, CodingKeyRepresentable, Sendable {
    case home, back, recents, notifications, screenshot, volumeUp, volumeDown, playPause, power, nextPhone

    public var title: String {
        switch self {
        case .home: "Home"
        case .back: "Back"
        case .recents: "Recent apps"
        case .notifications: "Notification panel"
        case .screenshot: "Screenshot"
        case .volumeUp: "Volume up"
        case .volumeDown: "Volume down"
        case .playPause: "Play/pause"
        case .power: "Screen on/off"
        case .nextPhone: "Next phone"
        }
    }

    /// The Android `KeyEvent` keycode the phone presses; nil for what the Mac does itself.
    public var androidKeyCode: UInt16? {
        switch self {
        case .home: 3
        case .back: 4
        case .recents: 187
        case .notifications: 83
        case .screenshot: 120
        case .volumeUp: 24
        case .volumeDown: 25
        case .playPause: 85
        case .power: 26
        case .nextPhone: nil
        }
    }

    /// Holding the shortcut repeats the action, as holding a volume key does.
    public var repeats: Bool { self == .volumeUp || self == .volumeDown }

    /// Control is the phone's Meta key, and recent Android versions use Meta with these keys for the
    /// same actions, so the defaults take nothing the phone would otherwise do. The rest start unbound.
    public static let defaults: [PhoneAction: Shortcut] = [
        .home: Shortcut(keyCode: 0x04, key: "H", control: true),
        .back: Shortcut(keyCode: 0x33, key: "⌫", control: true),
        .recents: Shortcut(keyCode: 0x30, key: "⇥", control: true),
        .notifications: Shortcut(keyCode: 0x2D, key: "N", control: true),
    ]
}

/// The phone that starting control drives: the chosen one while it is online, otherwise the first
/// phone online, so a single phone needs no choosing.
public func controlTarget(among devices: [DeviceInfo], preferred: String?) -> DeviceInfo? {
    let phones = devices.filter { $0.platform == "android" && $0.online }
    return phones.first { $0.id == preferred } ?? phones.first
}

/// The online phone after `current`, wrapping around; nil when no other phone is online.
public func nextControlTarget(after current: String, among devices: [DeviceInfo]) -> DeviceInfo? {
    let phones = devices.filter { $0.platform == "android" && ($0.online || $0.id == current) }
    guard let index = phones.firstIndex(where: { $0.id == current }) else { return phones.first { $0.online } }
    return (phones[(index + 1)...] + phones[..<index]).first { $0.online }
}
