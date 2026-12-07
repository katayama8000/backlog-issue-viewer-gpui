#!/usr/bin/env bash
# Build assets/AppIcon.icns from assets/icon.svg (macOS only).
# Run after editing the SVG and commit both files.
set -euo pipefail
cd "$(dirname "$0")/.."

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
set_dir="$tmp/AppIcon.iconset"
mkdir -p "$set_dir"
for size in 16 32 128 256 512; do
  swift scripts/render-svg.swift assets/icon.svg "$set_dir/icon_${size}x${size}.png" "$size"
  swift scripts/render-svg.swift assets/icon.svg "$set_dir/icon_${size}x${size}@2x.png" "$((size * 2))"
done
iconutil -c icns -o assets/AppIcon.icns "$set_dir"
echo assets/AppIcon.icns
