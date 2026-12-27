# Spellslinger

A fast, keyboard-driven Magic: The Gathering card search and deck companion
for the Linux desktop.

Search [Scryfall](https://scryfall.com) as you type, see what
[EDHREC](https://edhrec.com) says is played with a card and which combos
[Commander Spellbook](https://commanderspellbook.com) knows for it, edit your
[Archidekt](https://archidekt.com) decks, keep a buy list, and see which UK
shops have its cards in stock, all from one window, with optional Vim keys.

It also works without the window, as a launcher companion: a query on the
command line opens the results in an image viewer such as nsxiv.

## Contents

- [Features](#features)
- [Requirements](#requirements)
- [Building and installing](#building-and-installing)
- [Usage](#usage)
  - [Search window](#search-window)
  - [Card page](#card-page)
  - [Archidekt decks](#archidekt-decks)
  - [Buy list](#buy-list)
  - [Shops: Manaleak and Magic Madhouse](#shops-manaleak-and-magic-madhouse)
  - [Vim mode](#vim-mode)
  - [Command-line mode](#command-line-mode)
  - [Launcher integration](#launcher-integration)
- [Configuration and data](#configuration-and-data)
- [Prices](#prices)
- [Services and their APIs](#services-and-their-apis)
- [Development](#development)
- [License](#license)

## Features

- **Search as you type**: full Scryfall syntax, results the moment you pause,
  up to 175 cards with prices, most-played first. Invalid queries keep the last
  results and show Scryfall's reason.
- **Card pages**: a large image (double-faced cards flip), rules text,
  legality and price, plus EDHREC's recommendations (commander pages for
  commanders, filtered to their colour identity) and Commander Spellbook's
  combos.
- **Archidekt**: browse your decks, filter by section, add and remove cards,
  and create new decks. Each deck shows its estimated Commander bracket.
- **Buy list**: one keystroke to add a card; badges show which shops have each
  card in stock; compare Manaleak and Magic Madhouse and fill your carts.
- **Keyboard first**: optional Vim mode with motions, operators, counts and
  Vimium-style hints to reach anything on screen.
- **Themes**: Gruvbox, Catppuccin Mocha, Tokyo Night, Nord, Rosé Pine,
  Everforest, Dracula and Gruvbox Light.
- **Passwords stay private**: they live in your desktop keyring, never on disk
  in plain text or on the command line.

## Requirements

**To build:**

- Rust **1.96** or newer (`rustup update stable`). The build is pure Rust
  (TLS via rustls), so it needs no OpenSSL or other development packages.

**To run:**

- Linux with Wayland or X11, and a GPU driver with Vulkan or OpenGL.
- Optional, for the intended look: **JetBrainsMono Nerd Font** (found with
  `fc-match`; egui's built-in font is used without it).
- Optional, to log in to Archidekt or Manaleak: **`secret-tool`** (libsecret)
  and a Secret Service provider such as gnome-keyring, KWallet or KeePassXC.
- Optional, for command-line mode: an image viewer (**nsxiv**, sxiv, imv or
  feh), a picker (**fzf**, rofi, dmenu or noctalia) and `notify-send`.

On Arch Linux, for example:

```sh
sudo pacman -S rustup libsecret gnome-keyring ttf-jetbrains-mono-nerd nsxiv fzf
rustup default stable
```

## Building and installing

Install from a clone with `make`, which runs `cargo install` (the binary goes
to `~/.cargo/bin`) and then adds a desktop entry and icon, so **Scryfall
Launcher** shows up in your app launcher:

```sh
git clone https://github.com/juleswhi/spellslinger.git
cd spellslinger
make install
```

Or with Cargo directly, from a clone or straight from GitHub, then add the
desktop entry yourself (Cargo can't do that step):

```sh
cargo install --path . --locked
# or: cargo install --git https://github.com/juleswhi/spellslinger --locked
spellslinger --install-desktop
```

The desktop entry goes to `~/.local/share/applications/spellslinger.desktop`
and the icon to `~/.local/share/icons/hicolor/scalable/apps/`
(`$XDG_DATA_HOME` is respected). The entry starts the binary by its full path,
so it works even if your launcher doesn't have `~/.cargo/bin` on its `PATH`;
run `--install-desktop` again if you move the binary.

To build without installing:

```sh
cargo build --release        # binary at target/release/spellslinger
```

To update, pull and run `make install` again. To remove everything, run
`make uninstall` (or `spellslinger --uninstall-desktop`, then
`cargo uninstall spellslinger`).

For command-line mode's buy-list keys, link the nsxiv key handler once, from
the clone:

```sh
mkdir -p ~/.config/nsxiv/exec
ln -s "$PWD/nsxiv/key-handler" ~/.config/nsxiv/exec/key-handler
```

## Usage

### Search window

```sh
spellslinger                    # open the window
spellslinger --gui 't:dragon'   # open it with a search already run
```

The first time it runs, a welcome screen walks you through setting up your
Archidekt account, Manaleak, a search prompt, the theme and Vim mode, all
optional; press **Get started** (or Enter) to save and begin, and change any of
it later in Settings.

Opened without a query, the window starts on your Archidekt deck list (once
your username is set in Settings). Type a Scryfall query in the bar at the
top; it searches as soon as you pause typing (or press Enter).

- **Hover** a card for its type line, **click** it for its card page, or
  **right-click** for its menu: add it to the buy list or a deck, or open it on
  Scryfall. Messages appear briefly in the corner.
- While you type, a query Scryfall can't fully understand (often a term you're
  still writing, like `id:` with no colours yet) leaves the current results in
  place and turns the search bar's border red, with Scryfall's reason in the
  status bar. Enter shows the results (or the error) regardless.
- The **Decks**, **buy list** (cart), **search syntax** (book) and
  **Settings** (gear) buttons sit beside the search bar. The book opens
  [Scryfall's syntax guide](https://scryfall.com/docs/syntax), which deck
  searches use too.
- **Tab** puts you in the search bar from anywhere (but a dialog or a card
  page), and in a deck also switches between searching Scryfall and
  searching **this deck**. The deck search takes full Scryfall syntax
  (`t:creature mv<=1`, `o:"draw a card"`, `id:g`) and shows only the deck's
  cards that match, together with any section filter. Scryfall answers it:
  the app sends your query limited to the deck's cards by name, split into a
  few requests for a big deck, so it takes a moment. Terms about printings
  (`s:`, `a:`) match if any printing of the card does. Each search keeps its
  own text, and leaving the deck goes back to searching Scryfall. A line
  above the search bar says which it's searching.
- **Ctrl+6** switches to the previous view and back (with or without Vim
  mode): from a deck to the search you came from, say, and back to the same
  card in the deck.
- Esc closes the window (`:q` in Vim mode).

### Card page

Clicking a card (or `Enter` on it in Vim mode) opens its page:

- **The card**, large (click it to flip a double-faced card), with its rules
  text, set, price, Commander legality and how many EDHREC decks play it, and
  its menu's actions as buttons.
- **Printings**, from Scryfall: every printing of the card, newest first, each
  with its set, year and price (up to 350; past that, a link to the rest on
  Scryfall). Click one for its own page, whose menu adds that exact printing to
  a deck or the buy list. `P` in Vim mode unfolds them and scrolls there.
- **Played with**, from EDHREC. For a card that can be a commander (a
  legendary creature, or one that says so), this comes from its commander page:
  high-synergy cards, top cards, high-lift cards and the rest most played
  first, all within its colour identity. Under each card: the share of its
  decks that play it, and its synergy (how many points more often than other
  decks of its colours). For other cards, it comes from the card page: top
  cards, high-lift cards, the cards most often played alongside it and the
  commanders that play it most. Under each: the share of decks with this card
  that play it, and the lift (how many times likelier they are to than other
  decks).
- **Combos**, from Commander Spellbook: the 20 most popular combos with the
  card, with the other pieces, what each produces, what else it needs and the
  steps.

The sections start folded, with a count of what's inside; click a heading (or
`q` and its label in Vim mode) to unfold it. Any card on the page opens its own
page; Esc, Backspace, the Back button or the mouse's back button go back.

### Archidekt decks

Click **Decks** to list your Archidekt decks, each with its card count
(commanders included, sideboard and maybeboard not) and its estimated bracket,
and click a deck to see its cards (commander first, then by type) with
quantities, the card count and total price. Above a deck's cards is a button
per section (Commander, Creature, Instant, …, Land, and boards like Sideboard)
with its card count: click one to show only that section, or All for
everything.

Game changers (cards on the official Commander Game Changers list) have a
yellow lightning bolt by their name, on their cards and on the card page,
wherever they appear: searches, decks and the buy list.

Next to the deck's name is its **bracket** (1–5, from the official Commander
brackets), as Commander Spellbook estimates it from the deck's game changers,
mass land denial, extra turns and combos. A range like *3–4+* means the
estimate couldn't pin it down. Hover over it to see why: how many game
changers and which, and which kinds of combo push the deck up. The estimate
leaves out sideboards and maybeboards and is updated after you edit the deck.
Estimates are cached (in `brackets.json` in the cache folder), so the deck
list only asks again about decks that have changed on Archidekt, or after a
week.
Click it to open Commander Spellbook's *Find my combos* page, where you can
paste the list to see the combos themselves.

Set your account in Settings:

- **Username only** shows your public decks.
- **Username and password** logs in, which also lists private decks and lets
  you edit them from the cards' menus: *Add to deck* on search results, and
  *Add one* / *Remove one* / *Remove from deck* in a deck. Adding a printing
  that's already in the deck bumps its quantity; new cards go in uncategorised.
  A card that can be a commander also offers *Make commander*, which moves it
  into the deck's Commander section, replacing the current commander. When the
  deck already has one, *Add as second commander* is offered too, for partners
  and backgrounds. A commander offers *Remove as commander*, which puts it back
  in its other categories, or under its card type.

Logged in, the deck list has a **New deck** button: give the deck a name, pick
a format (Commander, Standard, Pioneer, Modern, Legacy, Vintage, Pauper, Brawl
or Oathbreaker) and whether it's private, and it's created and opened, empty
and ready for cards.

The last deck you opened or added to is the **quick deck**: `ga` / `gr` (or
`Ctrl+a` / `Ctrl+x`) in Vim mode add a card to it or remove one, from
anywhere. It's remembered between runs.

### Buy list

Add a card from its menu (or its page), or with `Ctrl-x` `b` in nsxiv. The
cart button (or `gb`) shows the list with each card's price and the total; a
card's menu offers *Remove from buy list* there.

The list is a plain text file of `Card Name - https://scryfall.com/card/...`
lines (see [Configuration and data](#configuration-and-data)).

### Shops: Manaleak and Magic Madhouse

While the buy list is open, the window checks [Manaleak](https://www.manaleak.com)
and [Magic Madhouse](https://magicmadhouse.co.uk) for every card in the
background, and badges each card a shop has in stock: **ML** for Manaleak,
**MM** for Magic Madhouse. Hover a badge for the copy and its price.

The buttons above the list open a shop's window:

- **ML Manaleak** / **MM Magic Madhouse** (`gm` / `gM`): the copy that shop
  would sell you for each card (your printing if it's in stock, otherwise the
  cheapest; non-foil and plain frames first; the best condition in stock), its
  price or "out of stock", with links.
- **£ Cheapest** (`gc`): both shops compared, with each card from whichever is
  cheaper (Magic Madhouse on a tie, as it needs no login). If a shop can't be
  checked, the window says so, and those cards are compared without it.

Each in-stock card has a tick box; untick any you don't want (or use **tick
all** / **untick all**). The totals and the **Add to cart** button count only
the ticked ones. **Check again** looks again; otherwise results are kept for as
long as the app is open.

**In a deck** the same three buttons sit at the top, next to *Open on
Archidekt*, and price that deck's cards: the section you've picked, if any,
otherwise the deck itself without its sideboard or maybeboard. Quantities
count (4× Lightning Bolt puts 4 copies in the cart, and the totals are per
copy), and basic lands start unticked. Once a shop window has checked a deck,
its cards carry the ML/MM badges too.

How the carts are filled:

- **Magic Madhouse** needs no login: the button opens one browser tab per
  card, each adding the card to that browser's cart.
- **Manaleak** needs your email and password in Settings (checked by logging
  in, then kept in your keyring). Manaleak keeps a cart in the browser's
  session, which the app can't reach, so it logs in itself and adds the cards
  to your account's saved cart. **Log out of manaleak.com in your browser
  first**, since a logged-in browser saves its own cart over them. Then press
  the button, and log back in on the site to see them.

### Vim mode

Turn on **Vim mode** in Settings. Press `?` (or F1) for a cheat sheet of every
key; the bar at the bottom shows the mode and any keys typed so far.

| Keys | Does |
| --- | --- |
| `i` `a` `I` `A` | type in the search bar (insert mode); `Esc` or `Ctrl-c` back to normal mode |
| `Enter` (insert) | go to normal mode on the first card (searching now if it hasn't yet) |
| `h` `l` `w` `b` `e` `W` `B` `E` `0` `^` `$` `f` `F` `t` `T` `;` `,` | move in the search text |
| `d` `c` `y` + motion, `dd` `cc` `yy`, `x` `X` `s` `D` `C` `r` `P` `u` `U` | edit the search text (`P` pastes; `U` or `Ctrl-r` redo); counts like `3w` work |
| `v` | visual selection in the search text (`d` `c` `y` `x` `o`) |
| `Ctrl-h` `Ctrl-j` `Ctrl-k` `Ctrl-l`, `gg` `G` | move between cards (or decks); hovering a card with the mouse moves there too |
| `n` / `p` | next / previous card, across rows (decks in the deck list); on a card page, the next or previous card's page, keeping its sections unfolded if they were |
| `Enter` | open the highlighted card's page (or deck); on a card page, `Enter` on the card opens its menu (`j`/`k`, `l`/`Enter`, `h`/`Esc`) |
| `q` | label everything on screen; type a label to open that card, deck or button |
| card page | `Ctrl-hjkl` through the cards below, `j`/`k` scroll, `Esc`/`Backspace` back |
| `gd` | your decks (`j`/`k` to move, `Enter` to open); `Backspace` goes back |
| `[` / `]` | in a deck, the previous / next section filter |
| `gb` | your buy list |
| `gm` / `gM` / `gc` | the buy list (or, in a deck, that deck) on Manaleak / on Magic Madhouse / the cheapest of both |
| `ga` / `gr`, or `Ctrl+a` / `Ctrl+x` | quick add / remove: in a deck, one copy more or fewer; in the buy list, `gr` removes the card; elsewhere, the quick deck |
| `Ctrl-6` | switch to the previous view (search, deck list, a deck or the buy list) and back, like Vim's alternate file; the card you had highlighted is highlighted again |
| `gs` | Settings |
| `?` | keyboard cheat sheet |
| `:q` | quit |

`Ctrl-c` works as `Esc` everywhere: it leaves insert mode and closes menus,
hints, the `:` line and dialogs.

### Command-line mode

A query on its own (without `--gui`) opens the results in an image viewer
instead of the window:

```sh
spellslinger 't:dragon c:r'          # search, view in nsxiv
spellslinger --buy-list              # view the buy list, with prices and total
spellslinger --decks [username]      # pick one of your public decks
spellslinger --deck <url-or-id>      # open a specific deck
spellslinger --list-decks <username> # one deck per line, for launchers
```

- In nsxiv, `Ctrl-x` `b` adds the current card (or every marked card in
  thumbnail mode) to the buy list, and `Ctrl-x` `d` removes it (needs the key
  handler; see [Building and installing](#building-and-installing)).
- `--decks` uses `$ARCHIDEKT_USER` if no username is given and picks with fzf
  from a terminal, otherwise rofi, dmenu or noctalia; set `$SCRYFALL_PICKER` to
  use something else. Only public decks are listed.
- `--list-decks` ends each line with the deck's id and swaps shell
  metacharacters in names for lookalikes, so a chosen line works as `--deck`
  arguments, quoted or not.
- Without a terminal, errors and "no matches" are shown as desktop
  notifications.

### Launcher integration

For the noctalia launcher,
add entries to `~/.config/noctalia/launcher.toml`:

```toml
# Type "scry <query>" to open the window with a search.
[shell.launcher.dmenu.entry.scryfall-gui]
label = "Scryfall search"
prefix = "scry"
glyph = "cards"
freeform = true
exec = "spellslinger --gui {query}"

# Type "deck" to pick one of your decks in the launcher.
[shell.launcher.dmenu.entry.decks]
label = "Archidekt decks"
prefix = "deck"
glyph = "cards"
command = "spellslinger --list-decks YOUR_ARCHIDEKT_USERNAME"
exec = "spellslinger --deck {selection}"

# Type "buy" to view the buy list.
[shell.launcher.dmenu.entry.buylist]
label = "Buy list"
prefix = "buy"
glyph = "cards"
command = "echo View buy list"
exec = "spellslinger --buy-list"
```

Other launchers work the same way: run `spellslinger --gui <query>`.

## Configuration and data

Spellslinger used to be called scryfall-launcher. On its first run it moves
the old `scryfall-launcher` config, data and cache folders to the new names,
and moves saved passwords to its own keyring entries when they're first
needed. `make install` also removes the old command and launcher entry.

| What | Where |
| --- | --- |
| Settings (usernames, theme, search prompt, Vim mode, quick deck) | `~/.config/spellslinger/settings.json` (`$XDG_CONFIG_HOME` is respected) |
| Archidekt and Manaleak passwords | your desktop keyring, via `secret-tool` (never written to disk in plain text) |
| Buy list | `~/.local/share/spellslinger/buy-list.txt` (`$XDG_DATA_HOME` is respected; set `$SCRYFALL_BUY_LIST` to use another file) |
| Image and exchange-rate cache | `~/.cache/spellslinger` (`$XDG_CACHE_HOME` is respected) |
| Desktop entry and icon | `~/.local/share/applications/` and `~/.local/share/icons/` (from `--install-desktop`) |

Settings, opened with the gear button (or `gs`):

- **Archidekt**: username, and optionally a password to log in.
- **Manaleak**: email and password, only needed to fill your Manaleak cart.
- **Search → Prompt**: added to every search, e.g. `f:commander` or `usd<5`.
  Your query is bracketed first, so `bolt or shock` with prompt `f:commander`
  searches `(bolt or shock) f:commander`. The prompt shows faintly in the
  search bar while it's set.
- **Appearance → Theme**, applied straight away.
- **Keyboard → Vim mode**.

## Prices

Prices are shown in GBP, converted from Scryfall's Cardmarket (EUR) price, or
its TCGplayer (USD) price when a card has no EUR one; "foil" marks a foil-only
price. The exchange rate (ECB, via frankfurter.dev) is fetched at most twice a
day and cached; without one, prices are shown in USD and EUR. Shop prices are
the shops' own, in GBP.

## Services and their APIs

| Service | Used for | API |
| --- | --- | --- |
| Scryfall | search, card data and images | [official](https://scryfall.com/docs/api) |
| EDHREC | recommendations | the JSON behind its pages (unofficial) |
| Commander Spellbook | combos and deck brackets | its public backend (unofficial) |
| Archidekt | decks, editing, new decks | the API its own site uses (unofficial) |
| Manaleak | stock and cart | its web pages (no API) |
| Magic Madhouse | stock and cart links | the search its own site uses (unofficial) |
| frankfurter.dev | exchange rates | [official](https://frankfurter.dev) |

Only Scryfall and frankfurter.dev document their APIs, so a change on any other
site can break the feature that uses it. Requests identify themselves as
`spellslinger/<version>` and are kept modest: lookups are cached, run a
few at a time, and stop when a site turns them away. Please respect each
site's terms.

## Development

```sh
cargo run                       # the window, with a debug build
cargo run -- --gui 'sol ring'   # with a search
cargo test                      # unit tests (no network needed)
cargo clippy --all-targets      # lints
cargo fmt                       # formatting
```

Dependencies are built optimised even in debug builds (see `Cargo.toml`), as
image decoding and rendering are slow without it; only this crate stays quick
to rebuild.

To try changes without touching your own settings or logging in to your
accounts, point the app at a scratch config and buy list:

```sh
XDG_CONFIG_HOME=/tmp/scry-test SCRYFALL_BUY_LIST=/tmp/scry-test/buy-list.txt cargo run
```

Source layout:

| Path | What |
| --- | --- |
| `src/main.rs` | entry point, Scryfall client, command-line mode |
| `src/gui/` | the window: grid, card page, shop windows, settings, welcome, keys, themes |
| `src/vim.rs` | Vim keys for the search bar and the window |
| `src/archidekt.rs` | Archidekt decks and editing |
| `src/edhrec.rs`, `src/combos.rs`, `src/bracket.rs` | recommendations, combos and deck brackets |
| `src/shops.rs`, `src/manaleak.rs`, `src/madhouse.rs` | shop stock checks and carts |
| `src/buylist.rs`, `src/settings.rs` | the buy list, settings and keyring |
| `src/desktop.rs`, `assets/` | the desktop entry and icon (`--install-desktop`) |
| `nsxiv/key-handler` | buy-list keys for nsxiv |

## License

[GNU General Public License, version 2](LICENSE).

Not affiliated with Wizards of the Coast, Scryfall, EDHREC, Commander
Spellbook, Archidekt, Manaleak or Magic Madhouse. Magic: The Gathering is a
trademark of Wizards of the Coast.
