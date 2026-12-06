#!/usr/bin/env bash
# Install the latest Backlog Issue Viewer.app from GitHub Releases.
#
#   curl -fsSL https://raw.githubusercontent.com/katayama8000/backlog-issue-viewer-gpui/main/install.sh | bash
#
# Files downloaded with curl do not get the com.apple.quarantine attribute, so
# macOS does not show the "cannot verify" warning for this unnotarized app.
# Set INSTALL_DIR to install somewhere other than /Applications.
set -euo pipefail

repo="katayama8000/backlog-issue-viewer-gpui"
app="Backlog Issue Viewer.app"
install_dir="${INSTALL_DIR:-/Applications}"

if [[ "$(uname -s)" != "Darwin" || "$(uname -m)" != "arm64" ]]; then
  echo "This app is only built for macOS on Apple silicon." >&2
  exit 1
fi

echo "Finding the latest release..."
url="$(curl -fsSL "https://api.github.com/repos/$repo/releases/latest" \
  | grep -o '"browser_download_url": *"[^"]*macos-arm64\.zip"' \
  | head -1 | sed 's/.*"\(https[^"]*\)"/\1/')"
if [[ -z "$url" ]]; then
  echo "Could not find a macOS download in the latest release." >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $url"
curl -fsSL -o "$tmp/app.zip" "$url"
ditto -x -k "$tmp/app.zip" "$tmp"

mkdir -p "$install_dir"
rm -rf "${install_dir:?}/$app"
ditto "$tmp/$app" "$install_dir/$app"

echo "Installed $install_dir/$app"
echo "Open it from Launchpad or: open \"$install_dir/$app\""
