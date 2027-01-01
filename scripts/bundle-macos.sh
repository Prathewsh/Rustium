#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Darwin ]]; then
    echo "The Rustium macOS bundle must be built on macOS." >&2
    exit 1
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
profile="${1:-release}"
case "$profile" in
    release) cargo build --locked --release -p rustium-browser ;;
    debug) cargo build --locked -p rustium-browser ;;
    *) echo "Usage: $0 [release|debug]" >&2; exit 2 ;;
esac

app="$CARGO_TARGET_DIR/macos/Rustium.app"
iconset="$CARGO_TARGET_DIR/macos/Rustium.iconset"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$iconset"

for size in 16 32 128 256 512; do
    doubled=$((size * 2))
    sips -z "$size" "$size" docs/logo.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$doubled" "$doubled" docs/logo.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Rustium.icns"
cp "$CARGO_TARGET_DIR/$profile/rustium-browser" "$app/Contents/MacOS/Rustium"

cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>Rustium</string>
    <key>CFBundleIdentifier</key>
    <string>org.rustium.browser</string>
    <key>CFBundleIconFile</key>
    <string>Rustium.icns</string>
    <key>CFBundleName</key>
    <string>Rustium</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>0.1.0</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

codesign --force --sign - "$app"
echo "$app"
