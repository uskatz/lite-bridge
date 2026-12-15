import AppKit

// A separate short-lived process gives each request exactly one decision.
let args = CommandLine.arguments
guard args.count == 4 else { exit(1) }
let application = NSApplication.shared
application.setActivationPolicy(.accessory)
let alert = NSAlert()
alert.messageText = "Allow this device to join LiteBridge?"
alert.informativeText = """
Tailscale address: \(args[2])
Platform: \(args[1])
Reported name: \(args[3])

Approve only if you just requested this connection and have checked the device address. The device can receive clipboard items, files and verification codes, manage devices and control compatible phones. This request expires in one minute.
"""
alert.alertStyle = .warning
alert.addButton(withTitle: "Deny")
alert.addButton(withTitle: "Approve")
application.activate(ignoringOtherApps: true)
exit(alert.runModal() == .alertSecondButtonReturn ? 0 : 1)
