#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --locked
bundle="target/Thread Browser.app/Contents"
mkdir -p "$bundle/MacOS"
cp target/debug/thread-browser "$bundle/MacOS/thread-browser"
cat > "$bundle/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.rustdatabase.thread-browser</string>
<key>CFBundleName</key><string>Thread Browser</string>
<key>CFBundleExecutable</key><string>thread-browser</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
