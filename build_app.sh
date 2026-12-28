#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"
APP_DIR="OTelViewer.app"
BUNDLE_BIN="$APP_DIR/Contents/MacOS"

PROFILE="debug"
if [[ "${1:-}" == "--release" || "${1:-}" == "release" ]]; then
    PROFILE="release"
fi

if [[ "$PROFILE" == "release" ]]; then
    cargo build --release
    BIN="target/release/otel-viewer"
else
    cargo build
    BIN="target/debug/otel-viewer"
fi

rm -rf "$APP_DIR"
mkdir -p "$BUNDLE_BIN"
cp "$BIN" "$BUNDLE_BIN/otel_viewer"

cat > "$APP_DIR/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>OTel Viewer</string>
    <key>CFBundleExecutable</key>
    <string>otel_viewer</string>
    <key>CFBundleIdentifier</key>
    <string>com.local.otel-viewer</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>OTel Viewer</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>0.1.0</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
</dict>
</plist>
PLIST

codesign --force --sign - "$APP_DIR" >/dev/null 2>&1 || true
echo "Built $APP_DIR ($PROFILE) — launch with: open $APP_DIR"
