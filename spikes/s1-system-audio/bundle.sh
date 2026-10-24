#!/bin/sh
# Wraps the probe in a minimal .app so macOS attributes the system-audio permission to it
# (with its own NSAudioCaptureUsageDescription) instead of to the terminal. Builds only:
# nothing is run and no permission is asked here.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out="$HOME/Library/Caches/ifa-build/s1-system-audio"
export CARGO_TARGET_DIR="$out"
# Same deployment target as Ifa; CoreAudio weak-linked so the binary still loads below 14.2.
MACOSX_DEPLOYMENT_TARGET=13.4 RUSTFLAGS="-C link-arg=-Wl,-weak_framework,CoreAudio" \
  cargo build --release --manifest-path "$here/Cargo.toml"
app="$out/S1Probe.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$out/release/s1-system-audio" "$app/Contents/MacOS/s1-system-audio"
cat > "$app/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>org.ifa.spike.s1probe</string>
  <key>CFBundleName</key><string>S1Probe</string>
  <key>CFBundleExecutable</key><string>s1-system-audio</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.4</string>
  <key>LSUIElement</key><true/>
  <key>NSAudioCaptureUsageDescription</key><string>S1 probe: measures the level of the computer's sound. Nothing is recorded.</string>
  <key>NSMicrophoneUsageDescription</key><string>S1 probe: measures the microphone level. Nothing is recorded.</string>
</dict></plist>
EOF
codesign --force --sign - "$app"
echo "built $app"
