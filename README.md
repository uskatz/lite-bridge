# LiteBridge in English

This is an independent English fork of [hongmono/lite-bridge](https://github.com/hongmono/lite-bridge), based on version 0.6.1. The macOS, Windows and Android apps share text, images, files and verification codes through a hub you run on Tailscale. You can also use a computer keyboard and mouse to control Android.

## Get the English apps

Open [English builds](https://github.com/uskatz/lite-bridge/actions/workflows/english.yml), select a successful run and download the artifact for your platform while signed in. Extract the ZIP. Open the Mac DMG, run the Windows EXE, or transfer the APK to your Android phone. These are test builds. The Windows executable is unsigned, the Mac build is signed locally, and the APK uses a temporary debug key. Android may require removing a previous build before installation, which deletes its local settings. There is no iPhone app.

## Choose one hub

1. Connect all devices to the same private Tailscale network. Limit TCP and UDP 18420 to your devices. Keep the host awake and signed in.
2. **Windows host** — Extract the Windows package and run LiteBridge-Hub.exe. Keep this window open. For automatic start at login, put a shortcut in shell:startup. **Mac host** — Move LiteBridge Hub into Applications on an Apple Silicon Mac and open it. Use the LB Hub menu. Run only one hub.
3. Use the host address shown in the console or LB Hub menu in every client, including the host computer if it should sync. Open the Windows client EXE, LiteBridge English on Mac, or the Android app. Connect one at a time. Check the device IP in Tailscale before approving on the host. On Windows, if there is no popup, type the displayed approval number into the hub console and press Enter within 55 seconds. Type NO to deny. If NEW REQUEST never appears, check Tailscale, the IP and the host firewall. Changing hosts requires pairing again. Existing devices on the same hub keep their access.
4. Use **Pause sync** or **Resume sync** on the device you want to pause. Desktop clients start unpaused on launch. Android resumes after reboot and has a Quick Settings tile. Pause blocks sync on that device. It does not erase information already delivered. Android notification access is needed for automatic code copying. Verification codes are hidden in LiteBridge notifications. Original message previews are controlled by your phone.

The bundled hub needs no separate Bun install. A command-line hub without a local approval helper rejects all new app enrollments. Run the Windows hub or Mac hub on one computer only.

## Security & privacy

LiteBridge reads sensitive things on your phone. This section covers what it reads, what it sends, and where that goes.

**What the Android app reads**

- **Notifications, through Android's notification access.** The app has no SMS permission. It reads the title and text of incoming notifications, which include SMS notifications, to find verification codes. Extraction runs on the phone and only matches a 4–8 digit number near a verification keyword. Dates, phone numbers, amounts and times are masked out before matching. Only the code, the package name of the app that posted the notification, and a timestamp leave the phone; the rest of the notification text does not.
- **Hidden OTP notifications (optional).** Android 15 hides the text of notifications that contain codes. Reading them needs the `RECEIVE_SENSITIVE_NOTIFICATIONS` app op, which only shell permission can grant: through Shizuku, or with `adb`.
- **The clipboard (optional, Shizuku).** Android lets only the foreground app and the keyboard read the clipboard. With Shizuku, LiteBridge runs a small shell-privileged watcher that sees each copy. It skips clips that Android marks sensitive. Without Shizuku, the phone sends only what you hand it through the share sheet or the quick settings tile.
- **Input injection (optional, Shizuku).** Phone control creates a virtual keyboard and mouse through Shizuku. LiteBridge does not capture, stream or record the phone's screen. You look at the phone while you control it.

**What leaves the phone, and where it goes**

| Data | Sent when | Goes to |
| --- | --- | --- |
| Verification code, the source app's package name, a timestamp | A code is found in a notification | The hub, then every other device on your hub |
| Clipboard text and images | You copy (with Shizuku), or use the share sheet or tile | The hub, then every other device on your hub |
| Files | You share them to LiteBridge | Uploaded to the hub; other devices download them |
| Update check | Every 12 hours | `api.github.com`, to find the latest release |

The hub is the only server involved, and you run it. LiteBridge has no account or cloud service of its own, and the apps include no analytics or crash-reporting libraries.

**Transport and trust**

- **TLS with certificate pinning.** Apps talk to the hub only over HTTPS and WSS. The hub makes a self-signed certificate on first start. Each app records the certificate's SHA-256 fingerprint when it first enrolls (trust on first use) and refuses any other certificate afterward. Compare the fingerprint in the app's settings with the one in the hub log once.
- **The hub sees content in plain text.** Encryption covers device-to-hub. The hub decrypts and relays clipboard contents and codes, so run it on a machine you trust.
- **Mouse movement over UDP is not encrypted by LiteBridge.** During phone control, pointer movement goes as UDP datagrams carrying a random per-session token; inside your tailnet, Tailscale's WireGuard tunnel still encrypts them. Keystrokes and clicks stay on the TLS WebSocket. If UDP is blocked, movement falls back to the WebSocket.
- **Tokens are stored as SHA-256 hashes on the hub.** `config.json` never holds a raw token. On devices, the Mac keeps its token in the Keychain, Windows in a DPAPI-sealed file, and Android in app-private storage with backups disabled.

**Exposure**

- **Keep the hub on your tailnet.** Bind it to the Tailscale IP (`LITEBRIDGE_HOST=100.x.y.z`, or `LITEBRIDGE_BIND` with Docker). Never bind it to a public interface.
- **Enrollment requires approval.** Every approved device may receive clipboard data, remove other devices and control phones running Shizuku. Approve only trusted devices.

**Retention**

- **Files are kept on the hub for 10 minutes.** After that the hub stops serving them, and a sweep that runs every minute deletes them. Received files stay in `~/Downloads/LiteBridge` on the Mac, and the Mac's download cache is pruned after 24 hours.
- **OTP clipboard wipe after 60 seconds**, on Mac and Windows, if the clipboard still holds the code. The phone also puts the code on its own clipboard, marked sensitive, and does not clear it. On Windows the code is also kept out of clipboard history and cloud sync. The Mac shows the code in a notification banner, which stays in Notification Center like any other notification.
- **What the Mac and Windows apps never send.** Anything copied while 1Password, Bitwarden, KeePassXC (and on Mac, the Passwords app; on Windows, KeePass) is in front, and anything marked concealed (`org.nspasteboard.ConcealedType` on Mac, excluded from clipboard history on Windows).

## How it compares

[KDE Connect](https://kdeconnect.kde.org) and [LocalSend](https://localsend.org) are mature and do more than LiteBridge in many areas, so pick by what you need. Both are built mainly around devices on the same local network. LocalSend focuses on sending files and text between nearby devices. KDE Connect covers a wide range of phone–desktop features. LiteBridge does less and is built around three things. It runs over Tailscale, so the phone stays connected on mobile data and across networks without port forwarding. It copies incoming verification codes to the computer's clipboard and clears them after a minute. It lets the computer's keyboard and mouse drive the phone, with a pointer on the phone and the phone's own keyboard app handling input. The costs: you run a hub, Tailscale is required, the phone must be Android, phone control and copy-to-send need Shizuku, and the Android app is installed from an APK.

## Requirements

| Part | Needs |
| --- | --- |
| Hub | Docker, or [Bun](https://bun.sh) 1.3 or later |
| Network | **[Tailscale](https://tailscale.com) is required.** Put the hub and every device on the same tailnet |
| Mac | macOS 14 or later |
| Windows | Windows 10 or later (64-bit) |
| Android | Android 13 or later |
| Optional | [Shizuku](https://shizuku.rikka.app), for copy-to-send, hidden OTPs and phone control |

## 1. Hub

The hub is a single Bun program with no runtime dependencies. Its data directory holds:

- `config.json`: enrolled devices, with token hashes only.
- `tls.crt`, `tls.key`: the certificate the hub made on first start.
- Files in transit, for up to 10 minutes.

The hub can run anywhere on your tailnet: the Mac itself ([Quick start](#quick-start-run-the-hub-on-your-mac)), a home server, or a cloud VM.

### With Docker

```sh
git clone https://github.com/uskatz/lite-bridge.git
cd lite-bridge/hub
LITEBRIDGE_BIND=100.x.y.z docker compose up -d --build
docker compose logs hub | head -3     # address and certificate fingerprint
```

Set `LITEBRIDGE_BIND` to the host's Tailscale IP. Left empty, the port opens on `127.0.0.1` only, so only that machine can connect. Data lives in the `hub-data` volume, so devices and the certificate survive a rebuilt container.

### Directly (Mac, Linux)

```sh
cd lite-bridge/hub
bun run build                       # dist/lite-bridge-hub, a single executable
LITEBRIDGE_HOST=100.x.y.z LITEBRIDGE_DATA_DIR=~/.lite-bridge ./dist/lite-bridge-hub serve
```

`bun src/main.ts serve` runs the same hub without building. For another platform, build with a target, for example `bun build src/main.ts --compile --target=bun-linux-x64 --outfile dist/lite-bridge-hub-linux`.

### Run the hub at login (Mac)

Fill in `__BINARY__`, `__HOST__` and `__DATA_DIR__` in [hub/deploy/com.litebridge.hub.plist](hub/deploy/com.litebridge.hub.plist), copy it to `~/Library/LaunchAgents/`, and run `launchctl load ~/Library/LaunchAgents/com.litebridge.hub.plist`. The hub logs to `__DATA_DIR__/hub.log`, and launchd restarts it if it exits.

Check the hub with `curl -k https://100.x.y.z:18420/health`. It answers `{"ok":true,"protocol":2}`.

### Environment variables

| Name | Default | Meaning |
| --- | --- | --- |
| `LITEBRIDGE_HOST` | `127.0.0.1` | Address to listen on. Use the Tailscale IP so other devices can connect |
| `LITEBRIDGE_PORT` | `18420` | Port, for both TCP (HTTPS, WSS) and UDP (mouse movement during phone control) |
| `LITEBRIDGE_DATA_DIR` | `./data` | Where `config.json`, the certificate and files in transit live |
| `LITEBRIDGE_ENROLLMENT` | Set to `closed` to disable pairing even with a local approval helper. |
| `LITEBRIDGE_BIND` | `127.0.0.1` | Docker Compose only: host IP to publish the port on |

On a cloud VM, also block port 18420 (TCP and UDP) on the public interface in the firewall.

### Managing devices (optional)

You normally list, rename and remove devices in any app's settings. The hub CLI does the same:

```sh
docker compose exec hub bun src/main.ts device list
docker compose exec hub bun src/main.ts device remove galaxy-z-fold8
```

A removed device disconnects at once and shows "This device was removed from the hub". To use it again, press **Register again** on that device.

## 2. Mac app

1. Download `LiteBridge-<version>.dmg` from [English builds](https://github.com/uskatz/lite-bridge/actions/workflows/english.yml) and open it.
2. Drag LiteBridge to **Applications** and open it. This test build is not notarized.
3. Enter the hub address (`100.x.y.z` or `hub.tailnet.ts.net`) and press **Connect**. The port defaults to 18420, and the device name defaults to the Mac's name.
4. Allow notifications when asked. The app shows banners for received clips, codes and newly enrolled devices.

The menu bar icon shows the connection state. **Settings…** has one page per topic:

| Page | Contents |
| --- | --- |
| Hub | Address, connection state, this Mac's name, certificate fingerprint, disconnect |
| Devices | Other enrolled devices, whether they are online, and a remove button |
| Sharing | Text, images and files, verification codes, notifications on receipt. Turning one off stops both sending and receiving |
| Phone control | Which phone to control (default **Automatic**: the first phone connected), the control toggle shortcut (default ⌃⌥⌘L), and the input-language key (default Caps Lock; right Command or F18 also work) |
| Phone shortcuts | Mac shortcuts for phone actions while controlling. See [Phone shortcuts](#phone-shortcuts) |
| Permissions & startup | Notification and Accessibility permissions, open at login (on by default) |
| Updates | Current version, automatic checks (on by default), check now, install. See [Updates](#updates) |

Good to know:

- **Open at login.** The app adds itself as a login item on first launch, so it reconnects after a restart. If macOS asks for approval, press **Open Login Items** in settings.
- **Permissions.** Clipboard sync needs nothing beyond notifications. Phone control needs **Accessibility**: when macOS asks, turn LiteBridge on in System Settings → Privacy & Security → Accessibility.
- **Scripted enrollment.** `/Applications/LiteBridge.app/Contents/MacOS/LiteBridge --enroll 100.x.y.z "MacBook Pro"`

## 3. Windows app

1. Download `LiteBridge-<version>-windows.exe` from [English builds](https://github.com/uskatz/lite-bridge/actions/workflows/english.yml), put it in a folder such as `%LOCALAPPDATA%\LiteBridge`, and run it. This Windows build is unsigned.
2. Enter the hub address and press **Connect**. The device name defaults to the computer's name.
3. Closing the settings window leaves the app running in the notification area. Click the icon for settings, right-click for the menu.

> This is the first Windows release. Releases after 0.6.0 are built by [GitHub Actions](docs/releasing.md), and the hub protocol and control flow are tested against a real hub, but keyboard and mouse hooks, the tray icon and the clipboard have not yet run on real Windows. If something goes wrong, check `%APPDATA%\LiteBridge\litebridge.log`.

It works like the Mac app, with these differences:

- **Hub version.** Windows devices need a hub from 0.5.0 or later. Older hubs reject them with "the hub does not know Windows devices"; rebuild the hub.
- **Startup.** The app adds itself to `HKCU\...\Run` on first launch. You can turn this off in settings.
- **Token storage.** The device token is sealed with DPAPI to your Windows account and kept in `%APPDATA%\LiteBridge`.
- **Phone control.** The toggle shortcut defaults to Ctrl+Alt+P and the input-language key to the Han/Eng key. Ctrl, Alt and Shift mean the same on the phone, and the Windows key is the phone's Meta. Phone shortcuts default to Win+H (Home), Win+Backspace (Back), Win+Tab (Recents) and Win+N (notifications). The PC pointer stays parked at the screen center while you control the phone. Windows does not hand over input while an elevated window is in front, so click another window first.
- **Updates.** The app notifies you of a new version and opens the release page from settings. It does not replace itself, because an unsigned executable gives it nothing to verify the download against.

## 4. Android app

1. On the phone, download `LiteBridge-<version>.apk` from [English builds](https://github.com/uskatz/lite-bridge/actions/workflows/english.yml) and open it. Allow installing from unknown sources if asked.
2. Open LiteBridge, enter the hub address and press **Connect**. The status at the top changes to something like "Connected: MacBook Pro".
3. In **Setup checklist**, tap each **Set up** button from the top. Each one opens the system screen it needs.

| Item | What it does | How to turn it on |
| --- | --- | --- |
| Notifications | Connection state and received items | Set up → Allow. If you declined twice, the app's notification settings open |
| Notification access | Finds codes in SMS and app notifications | Set up → allow LiteBridge. If Android says "Restricted setting", open **App info** → ⋮ → **Allow restricted settings**, then Set up again. With Shizuku running, one tap turns it on |
| Read hidden codes | Reads code notifications that Android 15+ hides | Start Shizuku, then Set up once |
| Send copied items automatically | Sends whatever you copy on the phone | See Shizuku below |
| No battery restrictions | Keeps the connection alive in the background | Set up → Allow. On Galaxy phones, also add LiteBridge to Settings → Battery → Background usage limits → Never sleeping apps |

The **Features** card turns text, images and files, codes and notifications on receipt on or off one by one. **Devices** lists other enrolled devices and removes them.

After a reboot LiteBridge reconnects by itself. The one thing to redo is starting Shizuku; the app posts a reminder when it is needed.

### Shizuku (optional)

Android lets only the foreground app and the keyboard read the clipboard, so sending what you copy needs Shizuku. LiteBridge uses it to run a small shell-privileged process that notices copies. The Android 15 permission for hidden codes and phone control also need shell permission. Without Shizuku, the share sheet, the quick settings tile and codes in unhidden notifications still work.

1. Install [Shizuku](https://shizuku.rikka.app).
2. In Shizuku, follow **Start via Wireless debugging**. It works on the phone alone, no computer needed.
3. In LiteBridge, tap Set up on **Send copied items automatically** and allow Shizuku **always**.
4. Tap Set up on **Read hidden codes**. This also turns on notification access.

## Using it

| To | Do this |
| --- | --- |
| Send text or an image, Mac → phone | Copy it on the Mac. Copying a single image file in Finder sends the image. Other files and folders are not sent |
| Send text or an image, phone → Mac | With Shizuku, just copy. Otherwise use **Send to computer** in the share sheet, or the **Send clipboard** quick settings tile |
| Send files, phone → Mac | **Send to computer** in the share sheet. Files land in `~/Downloads/LiteBridge` with a banner. Several files go as one zip. Images go to the Mac clipboard |
| Get a verification code | Nothing to do. When the SMS or notification arrives, the code is on the Mac clipboard with a banner |
| Turn LiteBridge on or off | Add the **LiteBridge** quick settings tile and tap it. The tile shows the connection state. Off stays off across reboots until you turn it back on |
| Start controlling the phone | Press the toggle shortcut (default ⌃⌥⌘L), or choose **Control (phone name)** in the menu bar. The Mac pointer freezes and a pointer appears on the phone. With several phones, each gets a menu item, and the one you pick becomes the shortcut's target |
| Return to the Mac | Press the shortcut again, or press the left and right mouse buttons together. Sleep and screen lock also return control |

While controlling the phone, ⌘ becomes Ctrl, so ⌘C, ⌘V, ⌘A and ⌘Z do the same thing on the phone. ⌥ becomes Alt and ⌃ becomes Meta. The input-language key, the Han/Eng key and ⌃Space become the phone keyboard's language switch (Shift+Space). Phone control needs Shizuku running.

Pointer movement goes over UDP so that one late packet on a mobile network does not hold up the ones behind it. If the hub's UDP port is blocked, the apps fall back to the WebSocket. On LTE the pointer can still stutter when the network holds packets; Wi-Fi is smoothest. While you control it, the phone turns off Wi-Fi power saving and uses low-latency mode. After a session, the menu bar shows the round-trip latency and whether input reached the phone evenly (stall count and longest stall).

Limits: 50 MB per file, 256 KB per text. A device never re-sends what it just received, so clips do not bounce between devices.

### Phone shortcuts

Phone actions without a key get Mac shortcuts under **Phone shortcuts** in settings. They apply only while controlling, and the key is not sent to the phone. The defaults use ⌃ (the phone's Meta), matching what recent Android does with Meta, so no phone shortcut is lost.

| Action | Default |
| --- | --- |
| Home | ⌃H |
| Back | ⌃⌫ |
| Recents | ⌃⇥ |
| Notification shade | ⌃N |
| Screenshot, volume up/down, play/pause, screen on/off | None |
| Next phone | None. Moves control to the next connected phone without releasing Mac input |

The toggle shortcut cannot be reused, and picking a combination another action uses removes it from that action. Holding a volume shortcut keeps changing the volume. The phone app presses these Android keys through Shizuku.

### Updates

Check the fork’s build page for new test packages. Automatic updates require a compatible signed release. Keep your hub and clients on compatible protocol versions.

## Uninstall

First remove the device from the hub, from another device's settings or with `device remove <name>` on the hub, so it no longer receives your clipboard. Then:

| Where | Steps |
| --- | --- |
| Windows | 1. Right-click the tray icon and choose **Quit LiteBridge**. 2. Run `LiteBridge-<version>-windows.exe --uninstall`. It removes the start-at-login entry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `LiteBridge`) and `%APPDATA%\LiteBridge` (settings, sealed hub link, log, cache). 3. Delete the exe. Received files stay in `Downloads\LiteBridge` until you delete them. LiteBridge writes nothing else to the system. To do step 2 by hand: `reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v LiteBridge /f` and `rmdir /s /q "%APPDATA%\LiteBridge"` |
| Mac | 1. In **Settings… → Permissions & startup**, turn off open at login, then choose **Quit LiteBridge** in the menu bar menu. 2. Move `/Applications/LiteBridge.app` to the Trash, and if LiteBridge still shows in System Settings → General → Login Items, remove it there. 3. Remove the rest: `security delete-generic-password -s com.litebridge.mac` (the hub link in the Keychain; repeat until it reports nothing found), `defaults delete com.litebridge.mac`, `rm -rf ~/Library/Caches/LiteBridge`. Received files stay in `~/Downloads/LiteBridge` until you delete them. 4. Optionally remove LiteBridge from System Settings → Privacy & Security → Accessibility, or run `tccutil reset All com.litebridge.mac` |
| Android | Long-press LiteBridge → **App info** → **Uninstall**. Android deletes its settings, token and cache with it. If you granted the hidden-notification permission through Shizuku, it goes away with the app. Remove the quick settings tile if it stays |
| Hub (Docker) | In `hub/`: `docker compose down -v` stops the hub and deletes the `hub-data` volume (devices, certificate, files). Then delete the clone |
| Hub (binary) | `launchctl unload ~/Library/LaunchAgents/com.litebridge.hub.plist`, delete that plist, the binary and the data directory (`LITEBRIDGE_DATA_DIR`, for example `~/.lite-bridge`) |

## Troubleshooting

| Symptom | Check |
| --- | --- |
| "Could not connect to the hub" when pressing Connect | Tailscale is on, and `curl -k https://<address>:18420/health` works from that device |
| The app stays on "Waiting to reconnect" | Same as above. When the hub comes back, apps reconnect on their own |
| "This device was removed from the hub" | It was removed from another device or the hub CLI. If you did that, press **Register again** |
| "The hub's certificate differs from enrollment" | The hub's data directory (`tls.crt`) changed. If you reinstalled the hub, press **Register again**. If not, check that nothing else is answering at the hub's address |
| "Update required" | The hub and app speak different protocol versions. Update both |
| Copying on the phone sends nothing | **Send copied items automatically** shows On in Setup checklist. After a reboot, restart Shizuku. The clipboard cannot be read while the phone is locked |
| Shizuku always shows "Not running" | If the Shizuku service is running, force-stop LiteBridge and open it again |
| Codes do not arrive | **Notification access** and **Read hidden codes** both show On. Check the code features in the Features card on the phone and on the Mac |
| No banners on the Mac | Allow LiteBridge in **Open Notification Settings** and check that notifications on receipt are on |
| The shortcut does not start control | If the menu bar says no phone is connected, the phone app is not on the hub. Also check that **Accessibility** shows Allowed in settings |
| No pointer on the phone | Check that Shizuku is running; the phone shows "Cannot receive keyboard and mouse control" when it is not. Shizuku started over wireless debugging can stop when the phone is plugged into a computer by USB or when debugging settings change |
| Input-language switch does nothing | In Samsung Keyboard's physical keyboard settings, the language switch shortcut should be Shift+Space |
| The connection drops after a while | Turn on **No battery restrictions**, and on Galaxy add LiteBridge to the never-sleeping list |

Connections ping every 60 seconds. After a drop they retry at 1, 2, 4, 8 and 15 seconds, and right away when the network changes. A code found while disconnected is sent if the phone reconnects within 60 seconds and dropped after that.

## Status

| Stage | Scope | State |
| --- | --- | --- |
| Phase 1 | Hub, per-device tokens, text clipboard, codes | Done |
| Phase 2 | Background clipboard with Shizuku, files and images | Done |
| v0.2 | TLS and certificate pinning, enrollment from the app, device list, feature toggles, release builds | Done |
| v0.3 | Control the phone with the Mac's keyboard and mouse | Done |
| v0.4 | Choose which phone to control, phone shortcuts, in-app updates | Done |
| v0.5 | Windows app, Android quick settings toggle, new Mac settings window | Done |
| Next | Stabilization | Planned |

## Development

The wire format is in [docs/protocol.md](docs/protocol.md).

| Where | Check |
| --- | --- |
| `hub/` | `bun test`. Input-channel latency: `bun bench/latency.ts` |
| `mac-agent/` | `swift run CoreChecks` (runs with Command Line Tools alone) |
| `windows-agent/` | `cargo test` (protocol and key rules, plus a real hub started with `bun` for enrollment, clipboard, files, certificates and removal). Hub idle timeout: `cargo test -- --ignored` |
| `android-agent/` | `./gradlew :app:testDebugUnitTest` (code extraction rules, update version comparison) |

From the release after 0.6.0, releases are built and published by GitHub Actions when a version tag is pushed. The steps, the files the in-app updaters expect, and the secrets the workflow needs are in [docs/releasing.md](docs/releasing.md). `scripts/check-version.sh` checks that every app carries the same version. For a local test build, use `mac-agent/scripts/build-dmg.sh`, `android-agent/scripts/build-release.sh` or `windows-agent/scripts/build-release.sh` (cross-builds from macOS with `rustup target add x86_64-pc-windows-gnu` and `brew install mingw-w64`).

The Windows app also builds and runs on macOS (`cd windows-agent && cargo run`), without keyboard and mouse control. Debug builds use a separate `LiteBridge-dev` folder. `LITEBRIDGE_SCREENSHOT=<png path>` saves the settings window as a PNG after 4.5 seconds and exits; `LITEBRIDGE_PAGE` (`hub`, `devices`, `sharing`, `control`, `shortcuts`, `app`) picks the first page shown.

A development Mac app comes from `LITEBRIDGE_DEV=1 mac-agent/scripts/build-app.sh`. It uses its own bundle ID and Keychain item, so it leaves your installed app alone.

Tokens, `config.json`, certificates and signing keys are never committed (`.gitignore`).

## Code signing policy

The fork does not use the upstream developer’s credentials or signing services. Test builds are not notarized. Build from source if you need your own signing identity.

### Privacy statement

LiteBridge has no server, account, analytics or crash reporting of its own. Clipboard contents, verification codes, files and device names go only to the hub that you run yourself, and through it to the other devices you enrolled on that hub. See [Security & privacy](#security--privacy) for exactly what is sent.

The only other network request is the update check: every 12 hours each app asks GitHub (`api.github.com`) for the latest LiteBridge release, and installing an update downloads it from `github.com`. These requests carry no clipboard contents, codes, files or device names; GitHub sees an ordinary HTTPS request (your IP address and the client's User-Agent, which on Windows includes the app version), under [GitHub's privacy statement](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement). On Mac and Windows you can turn automatic checks off in settings; the Android app always checks.

## License

Copyright © 2026 hongmono. LiteBridge is free software under the [GNU General Public License v3.0 or later](LICENSE) (`GPL-3.0-or-later`).

Releases up to and including 0.6.0 were published under the MIT License, and those copies stay under MIT. Later versions are GPL-3.0-or-later.
