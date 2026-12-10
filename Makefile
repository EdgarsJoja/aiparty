PREFIX ?= $(HOME)/.local
BIN    := target/release/aiparty

.PHONY: build install uninstall screenshots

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
