# Use rustup's toolchain even if Homebrew's older rustc comes first on PATH.
TOOLCHAIN_BIN := $(shell dirname "$$(rustup which rustc)" 2>/dev/null)
export PATH := $(TOOLCHAIN_BIN):$(PATH)

DEMO_DB  := dev/demo.sqlite3
DEMO_ENV := BACKLOG_VIEWER_DB=$(DEMO_DB) BACKLOG_SPACE=example.backlog.com BACKLOG_API_KEY=dummy

.PHONY: run dev demo demo-dev demo-db test test-watch lint release bundle icon clean help

help: ## Show targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-11s %s\n", $$1, $$2}'

run: ## Run once against your real space
	cargo run

dev: ## Rebuild + relaunch on every save (real space)
	watchexec -r -e rs,toml -- cargo run

demo: $(DEMO_DB) ## Run once against the fake 20k-issue DB
	$(DEMO_ENV) cargo run

demo-dev: $(DEMO_DB) ## Rebuild + relaunch on save (fake DB)
	$(DEMO_ENV) watchexec -r -e rs,toml -- cargo run

$(DEMO_DB):
	python3 scripts/seed_demo.py $(DEMO_DB)

demo-db: ## Regenerate the fake DB
	python3 scripts/seed_demo.py $(DEMO_DB)

test: ## Run tests
	cargo test

test-watch: ## Re-run tests on save
	watchexec -e rs -- cargo test

lint: ## Same checks as CI: format, clippy
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

release: ## Optimized build (target/release/backlog-issue-viewer)
	cargo build --release

bundle: release ## Package "Backlog Issue Viewer.app" + zip into dist/
	scripts/bundle-macos.sh

icon: ## Rebuild assets/AppIcon.icns from assets/icon.svg
	scripts/make-icon.sh

clean: ## Remove build output and the fake DB
	cargo clean
	rm -rf dev dist
