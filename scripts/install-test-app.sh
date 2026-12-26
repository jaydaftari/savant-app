#!/bin/bash
# Wrap target/<profile>/savant-desktop in a signed "Savant Test.app" and open it.
# Usage: scripts/install-test-app.sh [release|debug]   (default: release)
set -euo pipefail

PROFILE="${1:-release}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/$PROFILE/savant-desktop"
APP="$HOME/Applications/Savant Test.app"
EXE="$APP/Contents/MacOS/Savant-test"
ICONS="$ROOT/apps/desktop/src-tauri/icons"

[ -x "$BIN" ] || { echo "missing $BIN — build first" >&2; exit 1; }

# Stop only the test app, never the real Savant.
pkill -f "$EXE" 2>/dev/null && sleep 1 || true

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$EXE"
cp "$ICONS/icon.icns" "$APP/Contents/Resources/icon.icns"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key><string>Savant Test</string>
	<key>CFBundleDisplayName</key><string>Savant Test</string>
	<key>CFBundleIdentifier</key><string>ai.savant.desktop.test</string>
	<key>CFBundleExecutable</key><string>Savant-test</string>
	<key>CFBundleIconFile</key><string>icon</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleVersion</key><string>0.1.0</string>
	<key>CFBundleShortVersionString</key><string>0.1.0</string>
	<key>LSMinimumSystemVersion</key><string>11.0</string>
	<key>NSHighResolutionCapable</key><true/>
	<key>NSSpeechRecognitionUsageDescription</key>
	<string>Savant writes down what's said in your recordings, on this Mac, so you and your AI apps can search them.</string>
</dict>
</plist>
PLIST

codesign --force --sign "Savant Development" --identifier ai.savant.desktop.test "$APP"
codesign -vv "$APP"
open "$APP"
