PREFIX ?= $(HOME)/.local
BIN    := target/release/aiparty

.PHONY: build install uninstall

build:
	cargo build --release --locked

install: build
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/aiparty

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/aiparty
