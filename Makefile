# Build, install and uninstall spellslinger, with its desktop entry.
#
#   make install     cargo install, then add the launcher entry and icon
#   make uninstall   remove the launcher entry and icon, then cargo uninstall
#   make desktop     (re)write just the launcher entry and icon

CARGO ?= cargo
CARGO_HOME ?= $(HOME)/.cargo
BIN := $(CARGO_HOME)/bin/spellslinger

.PHONY: install uninstall desktop build test

# The app used to be called scryfall-launcher: its old command is removed.
OLD_BIN := $(CARGO_HOME)/bin/scryfall-launcher

install:
	$(CARGO) install --path . --locked
	"$(BIN)" --install-desktop
	@if [ -e "$(OLD_BIN)" ]; then $(CARGO) uninstall scryfall-launcher; fi

desktop:
	"$(BIN)" --install-desktop

uninstall:
	-"$(BIN)" --uninstall-desktop
	$(CARGO) uninstall spellslinger

build:
	$(CARGO) build --release

test:
	$(CARGO) test
