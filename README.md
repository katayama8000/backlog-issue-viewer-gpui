# Backlog Issue Viewer

A fast, local search app for your Backlog issues, built with [GPUI](https://www.gpui.rs/).

It downloads every issue you can access across all projects, keeps them on your Mac,
and searches them instantly as you type, with matches highlighted.

## Install

1. Download the latest `.zip` from
   [Releases](https://github.com/katayama8000/backlog-issue-viewer-gpui/releases/latest)
   (macOS, Apple silicon).
2. Unzip it and move **Backlog Issue Viewer.app** to Applications.
3. The first time, right-click the app and choose **Open** (it is not notarized).

## Getting started

1. Click the ⚙ button and enter your space (e.g. `example.backlog.com`) and API key
   (in Backlog: Personal Settings → API).
2. Click **Sync** to download your issues.
3. Start typing to search.

## Keyboard shortcuts

| Key              | Action                        |
| ---------------- | ----------------------------- |
| ↑ / ↓            | Move the selection            |
| Enter            | Open the issue in the browser |
| ⌘R               | Sync                          |
| ⌘,               | Settings                      |
| ⇧⌘D              | Toggle light / dark mode      |

## Good to know

- Search covers the issue key, summary, description and attachment file names.
  Separate words with spaces to match all of them.
- Sync only runs when you ask. After the first sync, it fetches only what changed.
- Comments and Wiki pages are not included yet.

## Development

See [DEVELOP.md](DEVELOP.md).
