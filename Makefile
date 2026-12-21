PREFIX ?= $(HOME)/.local
BIN    := target/release/aiparty

.PHONY: build install uninstall screenshots hooks

build:
	cargo build --release --locked

install: build
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/aiparty

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/aiparty

# Regenerate docs/screenshots/*.png (needs python3 with Pillow and DejaVu fonts).
screenshots:
	rm -rf target/screenshots
	cargo test --test e2e screenshots -- --ignored
	python3 scripts/render_screenshots.py

# Check formatting before every commit, as CI does.
hooks:
	git config core.hooksPath .githooks
