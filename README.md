# scryfall-launcher

## Prices

Prices are shown in GBP, converted from Scryfall's Cardmarket (EUR) price, or
its TCGplayer (USD) price when a card has no EUR one. "foil" marks a
foil-only price. The exchange rate (ECB, via frankfurter.dev) is fetched at most
twice a day and cached; without one, prices are shown in USD and EUR.

## Archidekt decks

```sh
scryfall-launcher --decks [username]      # pick one of your public decks
scryfall-launcher --deck <url-or-id>      # open a specific deck
```

`--decks` uses `$ARCHIDEKT_USER` if no username is given, and lists the decks in
fzf (from a terminal), otherwise rofi or dmenu; set `$SCRYFALL_PICKER` to use
something else. Only public decks are listed.

Cards are shown commander first, then the mainboard by type (creatures,
planeswalkers, instants, ... lands), then any categories that aren't part of the
deck (sideboard, maybeboard). The deck's card count and total price are printed
when it opens.

### noctalia launcher

Add entries to `~/.config/noctalia/launcher.toml`. Type `deck` to list your
decks right in the launcher, or `scry` to run a search:

```toml
[shell.launcher.dmenu.entry.decks]
label = "Archidekt decks"
prefix = "deck"
glyph = "cards"
command = "scryfall-launcher --list-decks YOUR_ARCHIDEKT_USERNAME"
exec = "scryfall-launcher --deck {selection}"

[shell.launcher.dmenu.entry.buylist]
label = "Buy list"
prefix = "buy"
glyph = "cards"
command = "echo View buy list"
exec = "scryfall-launcher --buy-list"

[shell.launcher.dmenu.entry.scryfall]
label = "Scryfall"
prefix = "scry"
glyph = "cards"
freeform = true
exec = "scryfall-launcher {query}"
```

`--list-decks` prints one deck per line ending in its id, with shell
metacharacters in deck names swapped for lookalikes, so the chosen line works
as `--deck` arguments quoted or not. When there's no terminal, errors and
"no matches" are shown as desktop notifications, and `--decks` picks with
`noctalia dmenu`.

## Buy list

While viewing cards in nsxiv, press `Ctrl-x` then `b` to add the current card
(or every marked card in thumbnail mode) to your buy list as
`Card Name - https://scryfall.com/card/...`. Cards already on the list are skipped.
`Ctrl-x` then `d` removes the current (or marked) card(s) from the list.

View the whole list in nsxiv, with current prices and the total:

```sh
scryfall-launcher --buy-list
```

The list lives at `~/.local/share/scryfall-launcher/buy-list.txt`
(`$XDG_DATA_HOME` is respected); set `$SCRYFALL_BUY_LIST` to use another file.

Install the nsxiv key-handler once:

```sh
mkdir -p ~/.config/nsxiv/exec
ln -s "$PWD/nsxiv/key-handler" ~/.config/nsxiv/exec/key-handler
```
