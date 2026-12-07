#!/usr/bin/env bash
# Package the release binary as "Backlog Issue Viewer.app" and zip it.
#
# Usage: scripts/bundle-macos.sh [VERSION] [OUT_DIR]
#   VERSION defaults to the version in Cargo.toml; OUT_DIR defaults to dist.
# Expects target/release/backlog-issue-viewer to exist (cargo build --release).
set -euo pipefail

cd "$(dirname "$0")/.."

version="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
out_dir="${2:-dist}"
app_name="Backlog Issue Viewer"
bin="target/release/backlog-issue-viewer"
arch="$(uname -m)"

[[ -x "$bin" ]] || { echo "missing $bin; run cargo build --release first" >&2; exit 1; }

app="$out_dir/$app_name.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/backlog-issue-viewer"
mkdir -p "$app/Contents/Resources"
cp assets/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$app_name</string>
  <key>CFBundleDisplayName</key><string>$app_name</string>
  <key>CFBundleIdentifier</key><string>io.github.katayama8000.backlog-issue-viewer</string>
  <key>CFBundleExecutable</key><string>backlog-issue-viewer</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Ad-hoc signature so the bundle (incl. Info.plist) is consistently signed.
# This is not a Developer ID signature; Gatekeeper still asks on first open.
codesign --force --deep --sign - "$app"

zip="$out_dir/backlog-issue-viewer-$version-macos-$arch.zip"
rm -f "$zip"
ditto -c -k --keepParent "$app" "$zip"
echo "$zip"
