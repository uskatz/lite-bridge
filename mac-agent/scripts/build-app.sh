#!/bin/zsh
# Builds build/LiteBridge.app. Signs with $LITEBRIDGE_SIGN_IDENTITY, else the first
# "Developer ID Application" identity, else ad hoc. A stable identity keeps the
# Keychain and privacy grants across rebuilds. LITEBRIDGE_DEV=1 builds "LiteBridge Dev.app"
# with its own bundle id, settings and Keychain item, for tests that must not touch the real app.
set -euo pipefail
cd ${0:A:h}/..

swift build -c release --product LiteBridge
binary=$(swift build -c release --product LiteBridge --show-bin-path)/LiteBridge
bundle_id=com.litebridge.mac.english
app=build/LiteBridge.app
if [[ ${LITEBRIDGE_DEV:-} == 1 ]]; then
  bundle_id=com.litebridge.mac.dev
  app="build/LiteBridge Dev.app"
fi
version=${LITEBRIDGE_VERSION:-0.6.1}
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp $binary "$app/Contents/MacOS/LiteBridge"

iconset=build/AppIcon.iconset
rm -rf $iconset && mkdir -p $iconset
for size in 16 32 128 256 512; do
  sips -z $size $size ../assets/icon/macos-1024.png --out $iconset/icon_${size}x${size}.png >/dev/null
  sips -z $((size * 2)) $((size * 2)) ../assets/icon/macos-1024.png --out $iconset/icon_${size}x${size}@2x.png >/dev/null
done
iconutil -c icns $iconset -o "$app/Contents/Resources/AppIcon.icns"
rm -rf $iconset

# The hub's certificate is self-signed and pinned by the app. App Transport Security rejects it for
# host names (Tailscale MagicDNS) before the pin is checked, so ATS is turned off; every request still
# goes over TLS to the pinned certificate.
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$bundle_id</string>
  <key>CFBundleName</key><string>LiteBridge</string>
  <key>CFBundleExecutable</key><string>LiteBridge</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSUIElement</key><true/>
  <key>NSAppTransportSecurity</key>
  <dict><key>NSAllowsArbitraryLoads</key><true/></dict>
</dict>
</plist>
PLIST

identity=${LITEBRIDGE_SIGN_IDENTITY:-$(security find-identity -p codesigning -v | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}
if [[ -n $identity ]]; then
  codesign --force --options runtime --timestamp --sign "$identity" "$app"
else
  codesign --force --sign - "$app"
fi
print "built $app (signed: ${identity:-ad hoc})"
