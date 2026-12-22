#!/bin/bash
# Builds dist/RustCommander.app and a zip of it. Usage: scripts/build-macos.sh [signing identity]
# With NOTARY_PROFILE (see `xcrun notarytool store-credentials`) Apple notarizes it as well.
set -euo pipefail
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo build --release --locked
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/RustCommander.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/rustcommander "$APP/Contents/MacOS/"
cp assets/icon.icns assets/Credits.html LICENSE NOTICE.md "$APP/Contents/Resources/"
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>RustCommander</string>
<key>CFBundleIdentifier</key><string>io.github.mitgor.rustcommander</string>
<key>CFBundleExecutable</key><string>rustcommander</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSHumanReadableCopyright</key><string>Copyright © 2026 mitgor. Based on muCommander. GPL v3 or later.</string>
<key>NSAppleEventsUsageDescription</key><string>Used to empty the Trash through the Finder.</string>
<key>CFBundleDocumentTypes</key><array><dict>
<key>CFBundleTypeName</key><string>Folder</string><key>CFBundleTypeRole</key><string>Viewer</string>
<key>LSHandlerRank</key><string>Alternate</string><key>LSItemContentTypes</key><array><string>public.folder</string></array>
</dict></array>
</dict></plist>
P
plutil -lint -s "$APP/Contents/Info.plist"
ID=${1:--}
# Apple's time stamp needs a real certificate.
codesign --force --options runtime $([ "$ID" = - ] || echo --timestamp) --entitlements scripts/entitlements.plist --sign "$ID" "$APP"
codesign --verify --strict "$APP"
ZIP=dist/RustCommander-$VERSION-macos-$(uname -m).zip
rm -f "$ZIP"
ditto -c -k --keepParent "$APP" "$ZIP"
if [ -n "${NOTARY_PROFILE:-}" ]; then
  xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$APP"
  ditto -c -k --keepParent "$APP" "$ZIP"
fi
echo "$PWD/$ZIP"
