PREFIX ?= $(HOME)/.local
BIN    := target/release/aiparty
SHARE  := $(DESTDIR)$(PREFIX)/share
ICONS  := $(SHARE)/icons/hicolor

# An icon cache left by another program hides icons installed after it.
# (Packages, which set DESTDIR, leave this to the package manager.)
refresh_icons = if [ -z "$(DESTDIR)" ] && [ -f "$(ICONS)/icon-theme.cache" ]; then \
	touch "$(ICONS)"; gtk-update-icon-cache -q -t -f "$(ICONS)" 2>/dev/null || true; fi

.PHONY: build install uninstall screenshots hooks

build:
	cargo build --release --locked

install: build
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/aiparty
	install -Dm644 assets/aiparty.svg $(ICONS)/scalable/apps/aiparty.svg
	install -Dm644 assets/aiparty.png $(ICONS)/256x256/apps/aiparty.png
# Not aiparty.desktop: GNOME would take notifications from "aiparty" for that
# app's, drop them at once, and start another aiparty when one is clicked.
	rm -f $(SHARE)/applications/aiparty.desktop
	install -Dm644 assets/aiparty-terminal.desktop $(SHARE)/applications/aiparty-terminal.desktop
	@$(refresh_icons)

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/aiparty
	rm -f $(ICONS)/scalable/apps/aiparty.svg $(ICONS)/256x256/apps/aiparty.png
	rm -f $(SHARE)/applications/aiparty.desktop $(SHARE)/applications/aiparty-terminal.desktop
	@$(refresh_icons)

# Regenerate docs/screenshots/*.png (needs python3 with Pillow and DejaVu fonts).
screenshots:
	rm -rf target/screenshots
	cargo test --test e2e screenshots -- --ignored
	python3 scripts/render_screenshots.py

# Check formatting before every commit, as CI does.
hooks:
	git config core.hooksPath .githooks
