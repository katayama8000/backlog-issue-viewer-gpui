# backlog-issue-viewer-gpui

A local, cross-project search viewer for Backlog issues, built with [GPUI](https://www.gpui.rs/)
(via [gpui-kit](https://gpui-kit.com) / gpui-component).

Fetches every issue your API key can see, stores them in SQLite with an FTS5 (trigram)
full-text index, and searches them instantly with match highlighting.

## Install

Download the latest `.zip` from
[Releases](https://github.com/katayama8000/backlog-issue-viewer-gpui/releases/latest)
(macOS, Apple silicon), unzip it and move **Backlog Issue Viewer.app** to Applications.
The app is not notarized, so open it the first time with right-click → **Open**
(or `xattr -d com.apple.quarantine "/Applications/Backlog Issue Viewer.app"`).

## Setup

Click the ⚙ Settings button (or press ⌘,) and enter your space (e.g. `example.backlog.com`)
and API key (Backlog → Personal Settings → API). They are saved to
`~/.config/backlog-issue-viewer/config.toml` with owner-only permissions (Save rewrites
the whole file). A pasted URL such as `https://example.backlog.com/projects/FOO` is
reduced to its host.
If you press Sync before setting them, the Settings dialog opens with a warning.

Alternatively, set environment variables (these take precedence over the file):

```sh
export BACKLOG_SPACE=example.backlog.com
export BACKLOG_API_KEY=xxxxxxxx
```

or write `~/.config/backlog-issue-viewer/config.toml` yourself:

```toml
space = "example.backlog.com"
api_key = "xxxxxxxx"
```

Then:

```sh
cargo run --release
```

Requires Rust 1.91+ (gpui-component depends on `notify` 9). If a Homebrew `rustc` is
ahead of rustup on your `PATH`, run via rustup's toolchain, e.g.
`PATH="$(dirname "$(rustup which rustc)"):$PATH" cargo run --release`.

## Development

```sh
make demo-dev   # rebuild + relaunch on save, using a fake 20k-issue DB (dev/demo.sqlite3)
make dev        # same, against your real space
make test       # tests (make test-watch to re-run on save)
make lint       # format + clippy, as in CI
make bundle     # build dist/Backlog Issue Viewer.app and a zip
make help       # all targets
```

### Releasing

CI (`.github/workflows/ci.yml`) runs format, clippy and tests on every push and PR.
To publish a release, bump `version` in `Cargo.toml`, commit, then tag and push:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

`.github/workflows/release.yml` builds the `.app` and attaches the zip to the GitHub
Release for that tag, creating the release if needed. Creating the release on github.com
works too: the zip is attached to it. The tag must match the `Cargo.toml` version.

Running the workflow manually from the Actions tab with a `tag` (re)builds and attaches the
app to that release; without a tag it only builds a workflow artifact.

The Makefile puts rustup's toolchain first on `PATH`, so a Homebrew `rustc` doesn't get in the way.

## Usage

| Key                 | Action                             |
| ------------------- | ---------------------------------- |
| type                | incremental search (AND of terms)  |
| ↑ / ↓, Ctrl-P / N   | move selection                     |
| Enter / double-click| open the issue in the browser      |
| ⌘R / Ctrl-R, Sync   | sync from Backlog                  |
| ⌘, / Ctrl-,         | open Settings (space, API key)     |
| ⇧⌘D / Ctrl-Shift-D  | toggle light / dark mode           |

- **Sync is manual.** First sync fetches everything (100 issues per request, sorted by
  creation). Later syncs fetch only issues updated since the newest `updated` seen
  (`updatedSince`, day granularity; the last day is re-fetched and upserted).
- Searched fields: issue key, summary, description, attachment file names.
- Terms of 3+ characters use the FTS5 trigram index (works for Japanese without word
  segmentation); 1–2 character terms fall back to `LIKE`.
- Attachments: metadata only, never downloaded.
- Comments and Wiki are out of scope (v0).
- Appearance follows the macOS light/dark setting until you toggle it with the sun/moon
  button; the explicit choice is remembered in `~/.config/backlog-issue-viewer/appearance`.

Data lives in the OS data dir, e.g. `~/Library/Application Support/backlog-issue-viewer/issues.sqlite3`.
Delete it to force a full re-sync. Switching to a different space clears the local issues
automatically, so the next sync is a clean full fetch. Override the path with `BACKLOG_VIEWER_DB=/path/to/file.sqlite3`.

## Layout

- `src/backlog.rs` — Backlog REST API v2 client (`/api/v2/issues`, 429 retry)
- `src/db.rs` — SQLite schema, FTS5 index, search, snippet + highlight ranges
- `src/sync.rs` — full / incremental sync on a background thread
- `src/app.rs` — GPUI view: search input, virtualized `uniform_list`, status bar
