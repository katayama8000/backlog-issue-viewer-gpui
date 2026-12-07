# Development

## Requirements

- macOS, Rust 1.91+ (via [rustup](https://rustup.rs); `rust-toolchain.toml` selects stable)
- `watchexec` for the watch targets (`brew install watchexec`)

The Makefile puts rustup's toolchain first on `PATH`, so an older Homebrew `rustc`
doesn't get in the way.

## Common tasks

```sh
make demo-dev   # rebuild + relaunch on save, using a fake 20k-issue DB
make dev        # same, against your real space
make test       # tests (make test-watch to re-run on save)
make lint       # format check + clippy, same as CI
make bundle     # build dist/Backlog Issue Viewer.app and a zip
make help       # all targets
```

`make demo` / `make demo-dev` create `dev/demo.sqlite3` with fake issues on first use
(`make demo-db` regenerates it, via `scripts/seed_demo.py`).

## Configuration

The Settings dialog writes `~/.config/backlog-issue-viewer/config.toml` (mode 0600,
the whole file is rewritten on save):

```toml
space = "example.backlog.com"
api_key = "xxxxxxxx"
```

Environment variables override the file:

| Variable            | Purpose                                          |
| ------------------- | ------------------------------------------------ |
| `BACKLOG_SPACE`     | Space host, e.g. `example.backlog.com`           |
| `BACKLOG_API_KEY`   | API key                                          |
| `BACKLOG_VIEWER_DB` | SQLite path (default: `~/Library/Application Support/backlog-issue-viewer/issues.sqlite3`) |

The light/dark choice is stored in `~/.config/backlog-issue-viewer/appearance`;
without it the app follows the macOS appearance.

## How it works

- **Sync** (`src/sync.rs`, `src/backlog.rs`): `GET /api/v2/issues` across all projects,
  100 per request, retrying on HTTP 429. The first sync sorts by creation date; later
  syncs use `updatedSince` from the newest `updated` seen (day granularity, so the last
  day is re-fetched and upserted). Switching to another space clears the local issues
  and the sync cursor.
- **Storage and search** (`src/db.rs`): SQLite with an FTS5 `trigram` index over key,
  summary, description and attachment names. Terms of 3+ characters use the index
  (works for Japanese without word segmentation); shorter terms fall back to `LIKE`.
  Up to 5,000 results per query. Attachments are stored as metadata only.
- **UI** (`src/app.rs`): GPUI via [gpui-kit](https://gpui-kit.com). Search runs on a
  background thread per keystroke; results render in a virtualized `uniform_list`.
- **Config** (`src/config.rs`): config file, environment overrides, appearance file.

Delete the database file to force a full re-sync.

## CI and releases

- `.github/workflows/ci.yml` runs format check, clippy and tests on every push and PR.
- `.github/workflows/release.yml` builds the `.app` and attaches the zip to the GitHub
  Release for a `v*` tag, creating the release if needed.
- `install.sh` (used by the README's `curl | bash` install) downloads the latest
  release's `*macos-arm64.zip` into `/Applications` (`INSTALL_DIR` overrides). Files
  fetched with curl get no quarantine attribute, so Gatekeeper does not block the
  unnotarized app. Keep the asset name ending in `macos-arm64.zip`.
- The app shows its version in the status bar. Only the release workflow builds with
  `BACKLOG_VIEWER_RELEASE=1`; any other build shows `vX.Y.Z-dev` and a **DEV** badge in
  the title bar.

To release, bump `version` in `Cargo.toml`, commit, then either push a tag:

```sh
git tag v0.2.0 && git push origin v0.2.0
```

or create the release on github.com. The tag must match the `Cargo.toml` version.
Running the workflow manually with a `tag` (re)builds and attaches the app to that
release; without a tag it only builds a workflow artifact.
