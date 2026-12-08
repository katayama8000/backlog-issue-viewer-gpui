<p align="center"><img src="assets/icon.svg" width="128" height="128" alt=""></p>

# Backlog Issue Viewer

A fast, local search app for your Backlog issues, built with [GPUI](https://www.gpui.rs/).

It downloads every issue you can access across all projects, keeps them on your Mac,
and searches them instantly as you type, with matches highlighted.

## Install

macOS on Apple silicon. Run this in Terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/katayama8000/backlog-issue-viewer-gpui/main/install.sh | bash
```

It downloads the latest release into Applications. Run it again to update.

<details>
<summary>Or download it manually</summary>

1. Download the latest `.zip` from
   [Releases](https://github.com/katayama8000/backlog-issue-viewer-gpui/releases/latest),
   unzip it and move **Backlog Issue Viewer.app** to Applications.
2. The app is not notarized by Apple, so macOS blocks the first launch. Close the
   warning, open **System Settings → Privacy & Security**, and click **Open Anyway**
   next to the message about Backlog Issue Viewer.

</details>

## Getting started

1. Click the ⚙ button and enter your space (e.g. `example.backlog.com`) and API key
   (in Backlog: Personal Settings → API).
2. Click **Sync** to download your issues.
3. Start typing to search.

## Keyboard shortcuts

| Key              | Action                        |
| ---------------- | ----------------------------- |
| ↑ / ↓            | Move the selection; ↑ on the first issue goes to search, ↓ from search goes to the list |
| Tab / ⇧Tab       | Move between search, Sync, theme, Settings and the list |
| ← / →            | Move between the buttons at the top |
| Esc              | Back to search from the list (typing there also goes to search) |
| Enter            | In search: go to the list. In the list: open the issue |
| ⌘Enter           | Open the selected issue (from search or the list) |
| ⌘-click          | Open the issue in the browser |
| Right-click      | Open, copy URL / key, Settings |
| ⇧⌘C              | Copy the issue URL            |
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
