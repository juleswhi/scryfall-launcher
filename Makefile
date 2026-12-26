# Build, install and uninstall scryfall-launcher, with its desktop entry.
#
#   make install     cargo install, then add the launcher entry and icon
#   make uninstall   remove the launcher entry and icon, then cargo uninstall
#   make desktop     (re)write just the launcher entry and icon

CARGO ?= cargo
CARGO_HOME ?= $(HOME)/.cargo
BIN := $(CARGO_HOME)/bin/scryfall-launcher

.PHONY: install uninstall desktop build test

install:
	$(CARGO) install --path . --locked
	"$(BIN)" --install-desktop

desktop:
	"$(BIN)" --install-desktop

uninstall:
	-"$(BIN)" --uninstall-desktop
	$(CARGO) uninstall scryfall-launcher

build:
	$(CARGO) build --release

test:
	$(CARGO) test
