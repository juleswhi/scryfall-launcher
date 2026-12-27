//! A window with a Scryfall search bar at the top and the results, as a grid
//! of card images, below it. The Decks button shows your Archidekt decks,
//! which can be edited from the cards' right-click menus once you've logged in
//! from Settings. With vim mode on (Settings), it's driven from the keyboard:
//! see `keys`.

mod alternate;
mod deck_bracket;
mod deck_search;
mod help;
mod keys;
mod new_deck;
mod page;
mod printings;
mod shop;
mod theme;
mod welcome;

use super::{
    BASE, Card, DOWNLOAD_CONCURRENCY, IMAGE_HOST, MAX_CARDS, Prices, RATES, Result,
    archidekt::{self, Account, DeckSummary, EntryRef},
    build_client, buylist, cache_dir, download, format_total, load_rates,
    settings::{self, DeckRef, Settings, Site},
    shops::Store,
    vim::{Mode, Vim},
};
use eframe::egui::{self, Align, FontFamily, FontId, Layout, Rect, RichText, Stroke, Vec2};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};
use tokio::{runtime::Handle, sync::Semaphore, task::JoinSet};

/// Cards are at least this wide; each row then stretches them to fill the
/// width evenly.
const MIN_CARD_WIDTH: f32 = 185.0;
/// The widest a card gets (one column in a narrow window aside), and the
/// size images are decoded at.
const MAX_CARD_WIDTH: f32 = 240.0;
/// Scryfall's "normal" images are 488x680.
const CARD_ASPECT: f32 = 680.0 / 488.0;
/// Room under each image for its name and price.
const CAPTION_HEIGHT: f32 = 38.0;
const GAP: f32 = 10.0;
/// The UI font, looked up with fontconfig; egui's own font is used if missing.
const FONT: &str = "JetBrainsMono NF";
/// The same font with icons at their real width, for centring them.
const ICON_FONT: &str = "JetBrainsMono NFP";
const SEARCH_FONT_SIZE: f32 = 30.0;
/// Height of the search bar and the buttons beside it.
const BAR_HEIGHT: f32 = 64.0;

// Nerd Font glyphs.
const ICON_SETTINGS: &str = "\u{f013}";
const ICON_DECKS: &str = "\u{f0638}";
const ICON_BUY_LIST: &str = "\u{f07a}";
const ICON_SYNTAX: &str = "\u{f02d}";
/// Scryfall's guide to its search syntax.
const SYNTAX_GUIDE: &str = "https://scryfall.com/docs/syntax";
/// A lightning bolt, by the names of game changers.
const ICON_GAME_CHANGER: &str = "\u{f0e7}";

// Theme: warm near-black with a yellow accent.

enum Face {
    Loading,
    Ready(egui::TextureHandle),
    Failed,
}

/// A card's place in the deck being viewed.
struct InDeck {
    entry: EntryRef,
    quantity: u32,
    section: String,
    /// False for sideboard, maybeboard and the like.
    counts: bool,
}

struct CardView {
    /// Everything Scryfall said about the card, for the card page.
    card: Arc<Card>,
    name: String,
    scryfall_id: String,
    type_line: String,
    /// Formatted when drawn, so the exchange rate can arrive after the cards.
    prices: Prices,
    url: String,
    faces: Vec<Face>,
    /// Which face is showing (double-faced cards flip on the card page).
    face: usize,
    /// Replaces the price under the card, e.g. EDHREC's "41% · ×4.4".
    caption: Option<String>,
    /// Set in the deck view.
    deck: Option<InDeck>,
    /// Removed from the deck: hidden, but kept so indices stay valid.
    removed: bool,
}

impl CardView {
    /// A card's view, with its images still to load.
    fn of(card: &Card) -> CardView {
        let faces = card.image_urls().len();
        CardView {
            card: Arc::new(card.clone()),
            name: card.name.clone(),
            scryfall_id: card.id.clone(),
            type_line: card.type_line.clone(),
            prices: card.prices.clone(),
            url: buylist::clean_url(&card.scryfall_uri),
            faces: (0..faces.max(1))
                .map(|_| {
                    if faces == 0 {
                        Face::Failed
                    } else {
                        Face::Loading
                    }
                })
                .collect(),
            face: 0,
            caption: None,
            deck: None,
            removed: false,
        }
    }
}

enum Status {
    Idle,
    Loading,
    Done,
    Error(String),
}

struct Results {
    status: Status,
    cards: Vec<CardView>,
    /// Bumped whenever `cards` is replaced, so late updates meant for an
    /// earlier list (which share its indices) can be ignored.
    generation: u64,
    /// Set when a search started by typing replaces the results, so the
    /// window shows them from the top.
    fresh: bool,
    /// Why the last search started by typing left the results alone.
    note: Option<Note>,
}

/// A search started by typing that didn't replace the results.
struct Note {
    query: String,
    text: String,
    /// Scryfall couldn't parse the query (as opposed to "no matches").
    invalid: bool,
}

/// Whether a search was asked for with Enter or started by typing.
#[derive(Clone, Copy, PartialEq)]
enum Trigger {
    Enter,
    Typing,
}

/// How long typing has to pause before searching.
const TYPING_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

type Shared = Arc<Mutex<Results>>;

/// A new, empty card list.
fn empty_list() -> Shared {
    Arc::new(Mutex::new(Results {
        status: Status::Loading,
        cards: Vec::new(),
        generation: 0,
        fresh: false,
        note: None,
    }))
}

/// A card in a list: the search results (or deck or buy list), or the cards
/// on a card page.
#[derive(Clone)]
struct CardRef {
    list: Shared,
    index: usize,
}

impl CardRef {
    fn is(&self, other: &CardRef) -> bool {
        Arc::ptr_eq(&self.list, &other.list) && self.index == other.index
    }

    /// Read the card, if it's (still) there.
    fn with<T>(&self, f: impl FnOnce(&CardView) -> T) -> Option<T> {
        self.list.lock().unwrap().cards.get(self.index).map(f)
    }
}

/// A short message shown in the corner of the window, e.g. "Added Sol Ring".
struct Toast {
    text: String,
    error: bool,
    at: std::time::Instant,
}

/// The current toast, set from the UI or from background tasks.
#[derive(Clone, Default)]
struct Toasts(Arc<Mutex<Option<Toast>>>);

impl Toasts {
    fn show(&self, ctx: &egui::Context, text: impl Into<String>) {
        self.set(ctx, text.into(), false);
    }

    fn error(&self, ctx: &egui::Context, text: impl Into<String>) {
        self.set(ctx, text.into(), true);
    }

    fn set(&self, ctx: &egui::Context, text: String, error: bool) {
        *self.0.lock().unwrap() = Some(Toast {
            text,
            error,
            at: std::time::Instant::now(),
        });
        ctx.request_repaint();
    }

    /// Draw the toast (if any) in the bottom-right corner, fading it out.
    fn draw(&self, ctx: &egui::Context, bottom_gap: f32) {
        const SHOWN: f32 = 3.0;
        const FADE: f32 = 0.5;
        let mut current = self.0.lock().unwrap();
        let Some(toast) = current.as_ref() else {
            return;
        };
        let age = toast.at.elapsed().as_secs_f32();
        if age >= SHOWN + FADE {
            *current = None;
            return;
        }
        let alpha = if age < SHOWN {
            1.0
        } else {
            1.0 - (age - SHOWN) / FADE
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
        let colour = if toast.error {
            theme::error()
        } else {
            theme::accent()
        };
        let corner = ctx.content_rect().right_bottom() - Vec2::new(16.0, 16.0 + bottom_gap);
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Tooltip)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(corner)
            .interactable(false)
            .show(ctx, |ui| {
                ui.multiply_opacity(alpha);
                egui::Frame::new()
                    .fill(theme::bg_raised())
                    .stroke(Stroke::new(1.5, colour))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.label(RichText::new(&toast.text).size(16.0).color(theme::text()));
                    });
            });
    }
}

#[derive(Clone, PartialEq)]
enum View {
    Search,
    Decks,
    Deck {
        id: u64,
        name: String,
    },
    BuyList,
    /// A card page (the top of `App::pages`).
    Card,
}

enum DeckList {
    NotLoaded,
    Loading,
    Loaded(Vec<DeckSummary>),
    Failed(String),
}

enum Login {
    LoggedOut,
    LoggingIn,
    LoggedIn(String),
    Failed(String),
}

/// Something a card's menu can do.
#[derive(Clone)]
enum Choice {
    SetQuantity(u32),
    /// Make the card in view a commander of its deck (`replace`: instead of
    /// the current ones), or with `make` false, stop it being one.
    SetCommander {
        make: bool,
        replace: bool,
    },
    AddToDeck(DeckRef),
    /// Take one copy out of a deck (`gr` outside a deck).
    RemoveFromDeck(DeckRef),
    BuyList,
    RemoveFromBuyList,
    OpenScryfall,
}

/// A menu choice for a card; handled once the grid is drawn.
struct CardAction {
    card: CardRef,
    choice: Choice,
}

/// One line of a card's menu, shared by the right-click and keyboard menus.
struct Entry {
    label: String,
    kind: EntryKind,
}

enum EntryKind {
    Choice(Choice),
    Submenu(Vec<(String, Choice)>),
    /// Greyed-out text, e.g. "Log in from Settings to edit decks".
    Note,
}

/// Something on screen a hint label can point at.
#[derive(Clone)]
enum Target {
    Card(CardRef),
    /// A deck section filter button (None: all).
    Filter(Option<String>),
    /// The New deck button.
    NewDeck,
    /// A shop button on the buy list (None: Cheapest).
    Shop(Option<Store>),
    /// A card page section heading: fold or unfold it.
    Section(page::Section),
    Deck(DeckSummary),
}

struct App {
    runtime: Handle,
    client: Client,
    cache: PathBuf,
    query: String,
    /// In a deck, the search box searches the deck's cards (Tab switches).
    deck_search: bool,
    /// The query of whichever search the box isn't doing now.
    other_query: String,
    /// Tab was pressed this frame (taken before egui sees it: see
    /// `raw_input_hook`).
    tab_pressed: bool,
    deck_matches: deck_search::SharedMatches,
    view: View,
    results: Shared,
    /// Loading the current results, aborted when something else is shown.
    task: Option<tokio::task::JoinHandle<()>>,
    focus_search: bool,
    /// Run a search on the first frame (from `--gui <query>`).
    search_on_start: bool,

    settings: Settings,
    account: Arc<Mutex<Option<Arc<Account>>>>,
    login: Arc<Mutex<Login>>,
    decks: Arc<Mutex<DeckList>>,
    /// A deck whose sections changed (a new commander), to reload once it's
    /// in view.
    deck_changed: Arc<Mutex<Option<u64>>>,
    /// Decks' card counts and brackets, from Commander Spellbook.
    ratings: deck_bracket::Ratings,

    settings_open: bool,
    form_username: String,
    form_password: String,
    form_manaleak_email: String,
    form_manaleak_password: String,
    /// Whether a Manaleak password is in the keyring for the saved email.
    manaleak_saved: bool,
    manaleak_login: Arc<Mutex<shop::ShopLogin>>,
    /// The email being checked in Settings, saved once the login works.
    pending_manaleak_email: Option<String>,
    /// A shop's window, while open.
    shop: Option<shop::ShopWindow>,
    /// What the shops have of the buy list's cards.
    stock: shop::Stock,

    // Vim mode (see `keys`).
    vim: Vim,
    /// The `:` command line, while typing one.
    command: Option<String>,
    /// A message for the status line, e.g. an unknown command.
    message: Option<String>,
    hints: Option<keys::Hints>,
    key_menu: Option<keys::KeyMenu>,
    /// Position of the highlighted card among those shown.
    card_cursor: usize,
    /// Position of the card under the mouse last frame.
    hovered_card: Option<usize>,
    /// Where the mouse was last frame, and whether it has moved since.
    last_pointer: Option<egui::Pos2>,
    pointer_moved: bool,
    deck_cursor: usize,
    /// In a deck, only the cards in this section (e.g. "Creature").
    deck_filter: Option<String>,
    /// Scroll the highlighted card or deck into view on the next frame.
    scroll_to_cursor: bool,
    /// Hint targets drawn last frame, with where they were.
    targets: Vec<(Target, Rect)>,
    /// Where each card (by index) was drawn last frame.
    card_rects: Vec<(CardRef, Rect)>,
    /// The grid's shape last frame, for moving and scrolling by rows.
    columns: usize,
    grid_offset: f32,
    grid_view: f32,
    /// A grid row's height as last drawn, and the card width it was drawn
    /// at: image, name, caption and the gaps between them.
    grid_row: Option<(f32, f32)>,
    /// The search box's cursor last frame, while typing.
    insert_cursor: usize,
    /// Move the search box's cursor to `vim.cursor` when it next takes focus.
    place_insert_cursor: bool,
    search_id: egui::Id,
    toasts: Toasts,
    /// The current place and the one before it, for Ctrl+6.
    place: Option<alternate::Place>,
    alternate: Option<alternate::Place>,
    /// A card to highlight once the list has loaded that far (after Ctrl+6).
    pending_cursor: Option<usize>,
    /// The first-run welcome, shown until it's finished or skipped.
    welcome: bool,
    /// The New deck dialog, while open.
    new_deck: Option<new_deck::NewDeckForm>,
    /// Open card pages, the one showing last (see `View::Card`).
    pages: Vec<page::CardPage>,
    /// The keyboard cheat sheet (`?`) is open.
    help_open: bool,
    /// The query as of last frame, to notice edits.
    query_seen: String,
    /// When the query last changed, until a search for it starts.
    query_changed_at: Option<std::time::Instant>,
    /// The query the current results (or attempt) are for.
    last_searched: String,
}

pub fn run(runtime: Handle, query: String) -> Result<()> {
    let client = build_client()?;
    let cache = cache_dir()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Scryfall")
            .with_app_id(env!("CARGO_PKG_NAME"))
            .with_inner_size([1200.0, 850.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Scryfall",
        options,
        Box::new(move |cc| {
            install_font(&cc.egui_ctx);
            warm_up(&runtime, &client, &cache, &cc.egui_ctx);
            let first_run = !Settings::exist();
            let settings = Settings::load();
            theme::set(&cc.egui_ctx, &settings.theme);
            let query_given = !query.trim().is_empty();
            let stock = shop::Stock::new(&client);
            let ratings = deck_bracket::Ratings::load(&cache);
            let mut app = App {
                ratings,
                runtime,
                client,
                cache,
                search_on_start: !query.trim().is_empty(),
                query,
                deck_search: false,
                other_query: String::new(),
                tab_pressed: false,
                deck_matches: Arc::default(),
                view: View::Search,
                results: Arc::new(Mutex::new(Results {
                    status: Status::Idle,
                    cards: Vec::new(),
                    generation: 0,
                    fresh: false,
                    note: None,
                })),
                task: None,
                focus_search: true,
                form_username: settings.archidekt_username.clone(),
                form_password: String::new(),
                form_manaleak_email: settings.manaleak_email.clone(),
                form_manaleak_password: String::new(),
                manaleak_saved: !settings.manaleak_email.is_empty()
                    && settings::load_password(Site::Manaleak, &settings.manaleak_email).is_some(),
                manaleak_login: Arc::default(),
                pending_manaleak_email: None,
                shop: None,
                stock,
                settings,
                account: Arc::new(Mutex::new(None)),
                login: Arc::new(Mutex::new(Login::LoggedOut)),
                decks: Arc::new(Mutex::new(DeckList::NotLoaded)),
                settings_open: false,
                vim: { Vim::default() },
                command: None,
                message: None,
                hints: None,
                key_menu: None,
                card_cursor: 0,
                hovered_card: None,
                last_pointer: None,
                pointer_moved: false,
                deck_cursor: 0,
                deck_filter: None,
                scroll_to_cursor: false,
                targets: Vec::new(),
                card_rects: Vec::new(),
                columns: 1,
                grid_offset: 0.0,
                grid_view: 0.0,
                grid_row: None,
                insert_cursor: 0,
                place_insert_cursor: false,
                search_id: egui::Id::unique("search"),
                toasts: Toasts::default(),
                pages: Vec::new(),
                new_deck: None,
                deck_changed: Arc::default(),
                welcome: first_run,
                place: None,
                alternate: None,
                pending_cursor: None,
                help_open: false,
                query_seen: String::new(),
                query_changed_at: None,
                last_searched: String::new(),
            };
            app.query_seen = app.query.clone();
            app.restore_login(&cc.egui_ctx); // this loads the decks too
            if !query_given {
                // Open on the deck list, in normal mode so j/k move through it.
                app.view = View::Decks;
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Fetch the exchange rate and open connections to Scryfall's API and image
/// CDN in the background, so the first search doesn't wait on handshakes.
fn warm_up(runtime: &Handle, client: &Client, cache: &Path, ctx: &egui::Context) {
    let (rates_client, cache, ctx) = (client.clone(), cache.to_owned(), ctx.clone());
    runtime.spawn(async move {
        let _ = RATES.set(load_rates(&rates_client, &cache).await);
        ctx.request_repaint(); // re-format any prices already shown
    });
    for url in [BASE, IMAGE_HOST] {
        let client = client.clone();
        runtime.spawn(async move { client.head(url).send().await });
    }
}

impl App {
    /// Log in with the saved username and keyring password, if there are both.
    fn restore_login(&mut self, ctx: &egui::Context) {
        let username = self.settings.archidekt_username.clone();
        if username.is_empty() {
            return;
        }
        match settings::load_password(Site::Archidekt, &username) {
            Some(password) => self.log_in(ctx, username, password),
            None => self.refresh_decks(ctx),
        }
    }

    fn log_in(&mut self, ctx: &egui::Context, username: String, password: String) {
        *self.login.lock().unwrap() = Login::LoggingIn;
        let account = Arc::new(Account::new(&self.client, &username, &password));
        let (slot, login, ctx2) = (self.account.clone(), self.login.clone(), ctx.clone());
        let (decks, client) = (self.decks.clone(), self.client.clone());
        self.runtime.spawn(async move {
            match account.login().await {
                Ok(name) => {
                    // Save under the spelling Archidekt uses.
                    let mut saved = Settings::load();
                    if saved.archidekt_username != name {
                        settings::forget_password(Site::Archidekt, &saved.archidekt_username);
                    }
                    saved.archidekt_username = name.clone();
                    let stored = saved
                        .save()
                        .and_then(|()| settings::save_password(Site::Archidekt, &name, &password));
                    *slot.lock().unwrap() = Some(account.clone());
                    *login.lock().unwrap() = match stored {
                        Ok(()) => Login::LoggedIn(name.clone()),
                        Err(e) => Login::Failed(format!("logged in, but {e}")),
                    };
                    load_decks(&client, Some(&account), &name, &decks).await;
                }
                Err(e) => *login.lock().unwrap() = Login::Failed(e.to_string()),
            }
            ctx2.request_repaint();
        });
    }

    fn log_out(&mut self, ctx: &egui::Context) {
        settings::forget_password(Site::Archidekt, &self.settings.archidekt_username);
        *self.account.lock().unwrap() = None;
        *self.login.lock().unwrap() = Login::LoggedOut;
        self.form_password.clear();
        self.refresh_decks(ctx);
    }

    fn current_account(&self) -> Option<Arc<Account>> {
        self.account.lock().unwrap().clone()
    }

    /// Reload the deck list: the account's own decks when logged in,
    /// otherwise the saved username's public decks.
    fn refresh_decks(&mut self, ctx: &egui::Context) {
        let account = self.current_account();
        let username = match &account {
            Some(a) => a.username().to_owned(),
            None => self.settings.archidekt_username.clone(),
        };
        if username.is_empty() {
            *self.decks.lock().unwrap() = DeckList::NotLoaded;
            return;
        }
        *self.decks.lock().unwrap() = DeckList::Loading;
        let (client, decks, ctx) = (self.client.clone(), self.decks.clone(), ctx.clone());
        self.runtime.spawn(async move {
            load_decks(&client, account.as_deref(), &username, &decks).await;
            ctx.request_repaint();
        });
    }

    /// Clear the results for a new list, returning its generation.
    fn reset_results(&mut self) -> u64 {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let mut results = self.results.lock().unwrap();
        results.status = Status::Loading;
        results.cards.clear();
        results.generation += 1;
        results.generation
    }

    /// The query as sent to Scryfall: what's typed, plus the prompt from
    /// Settings. The typed part is bracketed so an "or" in it doesn't swallow
    /// the prompt.
    fn full_query(&self) -> String {
        let typed = self.query.trim();
        let prompt = self.settings.search_prompt.trim();
        match (typed.is_empty(), prompt.is_empty()) {
            (true, _) => String::new(),
            (false, true) => typed.to_owned(),
            (false, false) => format!("({typed}) {prompt}"),
        }
    }

    fn start_search(&mut self, ctx: &egui::Context, trigger: Trigger) {
        let query = self.full_query();
        self.query_changed_at = None;
        if query.is_empty() || self.searching_deck() {
            return;
        }
        let (status_ok, noted) = {
            let r = self.results.lock().unwrap();
            (
                !matches!(r.status, Status::Error(_) | Status::Idle),
                r.note.is_some(),
            )
        };
        let same = query == self.last_searched && self.view == View::Search;
        if same && (trigger == Trigger::Typing || (status_ok && !noted)) {
            // Already showing (or fetching) these results: Enter just goes
            // back to the top.
            if trigger == Trigger::Enter {
                self.show_from_top();
            }
            return;
        }
        self.last_searched = query.clone();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.results.lock().unwrap().note = None;
        // Enter clears the results straight away; typing keeps them until
        // the new ones arrive, so a half-typed query doesn't blank the grid.
        let generation = match trigger {
            Trigger::Enter => {
                self.view = View::Search;
                self.show_from_top();
                Some(self.reset_results())
            }
            Trigger::Typing => None,
        };
        let (client, cache, results, ctx) = (
            self.client.clone(),
            self.cache.clone(),
            self.results.clone(),
            ctx.clone(),
        );
        self.task = Some(self.runtime.spawn(async move {
            let outcome = search(&client, &cache, &query, &results, &ctx, generation).await;
            finish(&results, &ctx, outcome);
        }));
    }

    /// Search shortly after typing stops, and again whenever the query changes.
    fn search_as_you_type(&mut self, ctx: &egui::Context) {
        if self.searching_deck() {
            self.search_deck_as_you_type(ctx);
            return;
        }
        if self.query != self.query_seen {
            self.query_seen = self.query.clone();
            self.query_changed_at = Some(std::time::Instant::now());
        }
        if let Some(at) = self.query_changed_at {
            let wait = TYPING_DELAY.saturating_sub(at.elapsed());
            if wait.is_zero() {
                self.start_search(ctx, Trigger::Typing);
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        if std::mem::take(&mut self.results.lock().unwrap().fresh) {
            self.view = View::Search;
            self.show_from_top();
        }
    }

    /// Highlight the first card and scroll to the top.
    fn show_from_top(&mut self) {
        self.pending_cursor = None;
        self.card_cursor = 0;
        self.grid_offset = 0.0;
        self.scroll_to_cursor = true;
    }

    fn show_decks(&mut self, ctx: &egui::Context) {
        self.view = View::Decks;
        if matches!(
            *self.decks.lock().unwrap(),
            DeckList::NotLoaded | DeckList::Failed(_)
        ) {
            self.refresh_decks(ctx);
        }
    }

    fn open_buy_list(&mut self, ctx: &egui::Context) {
        self.view = View::BuyList;
        self.show_from_top();
        let generation = self.reset_results();
        let loader = Loader::new(&self.client, &self.cache, &self.results, ctx, generation);
        let (client, results, ctx) = (self.client.clone(), self.results.clone(), ctx.clone());
        self.task = Some(self.runtime.spawn(async move {
            let outcome = async {
                let cards = buylist::cards(&client).await?;
                let mut loads = JoinSet::new();
                for card in &cards {
                    let index = loader.push(card, |_| {});
                    loader.load_images(&mut loads, index, card);
                }
                results.lock().unwrap().status = Status::Done;
                ctx.request_repaint();
                loads.join_all().await;
                Ok(Outcome::Shown)
            }
            .await;
            finish(&results, &ctx, outcome);
        }));
    }

    fn buy_list_header(&mut self, ui: &mut egui::Ui) {
        // Badge the cards the shops have in stock.
        let cards: Vec<Arc<Card>> = {
            let results = self.results.lock().unwrap();
            results
                .cards
                .iter()
                .filter(|c| !c.removed)
                .map(|c| c.card.clone())
                .collect()
        };
        self.check_stock(ui.ctx(), &cards);
        let (count, total) = {
            let results = self.results.lock().unwrap();
            results
                .cards
                .iter()
                .filter(|c| !c.removed)
                .fold((0, 0.0), |(n, t), c| (n + 1, t + c.prices.value()))
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("Buy list").size(22.0).color(theme::accent()));
            if count > 0 {
                let cards = if count == 1 { "card" } else { "cards" };
                ui.label(
                    RichText::new(format!("{count} {cards} · {}", format_total(total))).weak(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.shop_buttons(ui);
                });
            }
        });
        ui.add_space(8.0);
    }

    /// The £ Cheapest, MM and ML buttons, right to left, for the buy list or
    /// the deck in view.
    fn shop_buttons(&mut self, ui: &mut egui::Ui) {
        let button = ui
            .button(RichText::new("£  Cheapest").size(16.0))
            .on_hover_text("Each card from whichever shop has it cheapest, into that shop's cart");
        if button.clicked() {
            self.open_shop(ui.ctx(), None);
        }
        self.targets.push((Target::Shop(None), button.rect));
        for store in Store::ALL.into_iter().rev() {
            let button = ui
                .button(RichText::new(format!("{}  {}", store.badge(), store.name())).size(16.0))
                .on_hover_text(format!(
                    "What {} has in stock, and adding it to your cart",
                    store.name()
                ));
            if button.clicked() {
                self.open_shop(ui.ctx(), Some(store));
            }
            self.targets.push((Target::Shop(Some(store)), button.rect));
        }
    }

    /// The deck's cards with how many of each, to buy: those shown if a
    /// section is picked, otherwise the deck itself (no sideboard or
    /// maybeboard).
    pub(super) fn deck_lines(&self) -> Vec<(Arc<Card>, u32)> {
        let filtered = self.deck_filter.is_some() || self.deck_search_filter().is_some();
        let shown = self.shown();
        let results = self.results.lock().unwrap();
        shown
            .iter()
            .filter_map(|&i| results.cards.get(i))
            .filter_map(|c| {
                let deck = c.deck.as_ref()?;
                (filtered || deck.counts).then(|| (c.card.clone(), deck.quantity))
            })
            .collect()
    }

    /// Reload the deck in view if its sections changed (a card moved in or
    /// out of Commander), keeping its section filter.
    fn reload_changed_deck(&mut self, ctx: &egui::Context) {
        let View::Deck { id, name } = self.view.clone() else {
            return;
        };
        let mut changed = self.deck_changed.lock().unwrap();
        if *changed != Some(id) {
            return;
        }
        *changed = None;
        drop(changed);
        let filter = self.deck_filter.clone();
        self.open_deck(ctx, &DeckSummary::new(id, &name));
        self.deck_filter = filter;
    }

    fn open_deck(&mut self, ctx: &egui::Context, deck: &DeckSummary) {
        self.remember_quick_deck(ctx, &DeckRef::of(deck));
        self.deck_filter = None;
        self.view = View::Deck {
            id: deck.id,
            name: deck.name.clone(),
        };
        self.card_cursor = 0;
        self.grid_offset = 0.0;
        self.scroll_to_cursor = true;
        let generation = self.reset_results();
        let loader = Loader::new(&self.client, &self.cache, &self.results, ctx, generation);
        let (client, account, results, ctx) = (
            self.client.clone(),
            self.current_account(),
            self.results.clone(),
            ctx.clone(),
        );
        let id = deck.id;
        let rate = self.rate_open_deck(id);
        self.task = Some(self.runtime.spawn(async move {
            let outcome = async {
                let deck = archidekt::load_deck(&client, account.as_deref(), id).await?;
                rate.loaded(&deck.entries, &ctx);
                let mut loads = JoinSet::new();
                for entry in deck.entries {
                    let index = loader.push(&entry.card, |view| {
                        view.deck = Some(InDeck {
                            entry: entry.entry.clone(),
                            quantity: entry.quantity,
                            section: entry.section.clone(),
                            counts: entry.in_deck,
                        });
                    });
                    loader.load_images(&mut loads, index, &entry.card);
                }
                results.lock().unwrap().status = Status::Done;
                ctx.request_repaint();
                loads.join_all().await;
                Ok(Outcome::Shown)
            }
            .await;
            finish(&results, &ctx, outcome);
        }));
    }

    /// Make `deck` the one `ga`/`gr` use outside a deck.
    fn remember_quick_deck(&mut self, ctx: &egui::Context, deck: &DeckRef) {
        if self.settings.quick_deck.as_ref() != Some(deck) {
            self.settings.quick_deck = Some(deck.clone());
            self.save_settings(ctx);
        }
    }

    /// `ga` / `gr` on the highlighted card. In a deck: one more or one fewer
    /// copy. In the buy list, `gr` takes it off the list. Otherwise: add to or
    /// remove from the quick deck (the deck last opened or added to).
    pub(super) fn quick_edit(&mut self, ctx: &egui::Context, add: bool) {
        let Some(card) = self.highlighted_card() else {
            return;
        };
        let quantity = card.with(|c| c.deck.as_ref().map(|d| d.quantity)).flatten();
        let (deck, in_buy_list) = self.list_context(&card);
        let choice = match (deck, quantity) {
            (Some(_), Some(q)) => {
                Choice::SetQuantity(if add { q + 1 } else { q.saturating_sub(1) })
            }
            _ if in_buy_list && !add => Choice::RemoveFromBuyList,
            _ => {
                let Some(deck) = self.settings.quick_deck.clone() else {
                    self.toasts.error(
                        ctx,
                        "Open a deck first: ga and gr use the last one you opened",
                    );
                    return;
                };
                if add {
                    Choice::AddToDeck(deck)
                } else {
                    Choice::RemoveFromDeck(deck)
                }
            }
        };
        self.handle(ctx, CardAction { card, choice });
    }

    fn handle(&mut self, ctx: &egui::Context, action: CardAction) {
        let CardAction { card, choice } = action;
        let index = card.index;
        let (deck_in_view, _) = self.list_context(&card);
        let toasts = self.toasts.clone();
        let (results, generation) = {
            let r = card.list.lock().unwrap();
            (card.list.clone(), r.generation)
        };
        let Some((name, scryfall_id, url, entry)) =
            results.lock().unwrap().cards.get(index).map(|c| {
                (
                    c.name.clone(),
                    c.scryfall_id.clone(),
                    c.url.clone(),
                    c.deck.as_ref().map(|d| d.entry.clone()),
                )
            })
        else {
            return;
        };
        match choice {
            Choice::BuyList => match buylist::add_card(&name, &url) {
                Ok(true) => toasts.show(ctx, format!("Added {name} to the buy list")),
                Ok(false) => toasts.show(ctx, format!("{name} is already on the buy list")),
                Err(e) => toasts.error(ctx, format!("couldn't add to the buy list: {e}")),
            },
            Choice::RemoveFromBuyList => match buylist::remove_card(&url) {
                Ok(_) => {
                    let mut r = results.lock().unwrap();
                    if r.generation == generation
                        && let Some(card) = r.cards.get_mut(index)
                    {
                        card.removed = true;
                    }
                    drop(r);
                    toasts.show(ctx, format!("Removed {name} from the buy list"));
                }
                Err(e) => toasts.error(
                    ctx,
                    format!("couldn't remove {name} from the buy list: {e}"),
                ),
            },
            Choice::OpenScryfall => ctx.open_url(egui::OpenUrl::new_tab(url)),
            Choice::AddToDeck(deck) => {
                let Some(account) = self.current_account() else {
                    toasts.error(ctx, "Log in to Archidekt from Settings to edit decks");
                    return;
                };
                self.remember_quick_deck(ctx, &deck);
                let ctx = ctx.clone();
                self.runtime.spawn(async move {
                    match account.add_card(deck.id, &scryfall_id).await {
                        Ok(1) => toasts.show(&ctx, format!("Added {name} to {}", deck.name)),
                        Ok(n) => toasts.show(&ctx, format!("{} now has {n}x {name}", deck.name)),
                        Err(e) => {
                            toasts.error(&ctx, format!("couldn't add {name} to {}: {e}", deck.name))
                        }
                    }
                });
            }
            Choice::RemoveFromDeck(deck) => {
                let Some(account) = self.current_account() else {
                    toasts.error(ctx, "Log in to Archidekt from Settings to edit decks");
                    return;
                };
                let ctx = ctx.clone();
                self.runtime.spawn(async move {
                    match account.remove_one(deck.id, &scryfall_id, &name).await {
                        Ok(Some(0)) => {
                            toasts.show(&ctx, format!("Removed {name} from {}", deck.name))
                        }
                        Ok(Some(n)) => {
                            toasts.show(&ctx, format!("{} now has {n}x {name}", deck.name))
                        }
                        Ok(None) => toasts.error(&ctx, format!("{name} isn't in {}", deck.name)),
                        Err(e) => toasts.error(
                            &ctx,
                            format!("couldn't remove {name} from {}: {e}", deck.name),
                        ),
                    }
                });
            }
            Choice::SetCommander { make, replace } => {
                let Some(account) = self.current_account() else {
                    toasts.error(ctx, "Log in to Archidekt from Settings to edit decks");
                    return;
                };
                let (Some((id, deck_name)), Some(entry)) = (deck_in_view, entry) else {
                    return;
                };
                let (changed, ctx) = (self.deck_changed.clone(), ctx.clone());
                self.runtime.spawn(async move {
                    match account.set_commander(id, &entry, make, replace).await {
                        Ok(()) => {
                            *changed.lock().unwrap() = Some(id);
                            toasts.show(
                                &ctx,
                                match (make, replace) {
                                    (true, true) => {
                                        format!("{name} is now {deck_name}'s commander")
                                    }
                                    (true, false) => {
                                        format!("{name} is now a commander of {deck_name}")
                                    }
                                    (false, _) => format!("{name} is no longer a commander"),
                                },
                            );
                        }
                        Err(e) => toasts.error(
                            &ctx,
                            format!("couldn't change {deck_name}'s commander: {e}"),
                        ),
                    }
                    ctx.request_repaint();
                });
            }
            Choice::SetQuantity(quantity) => {
                let Some(account) = self.current_account() else {
                    toasts.error(ctx, "Log in to Archidekt from Settings to edit decks");
                    return;
                };
                let (Some((id, deck_name)), Some(entry)) = (deck_in_view, entry) else {
                    return;
                };
                let ctx = ctx.clone();
                self.runtime.spawn(async move {
                    match account.set_quantity(id, &entry, quantity).await {
                        Ok(()) => {
                            let mut r = results.lock().unwrap();
                            if r.generation == generation
                                && let Some(card) = r.cards.get_mut(index)
                            {
                                if quantity == 0 {
                                    card.removed = true;
                                } else if let Some(deck) = card.deck.as_mut() {
                                    deck.quantity = quantity;
                                }
                            }
                            drop(r);
                            if quantity == 0 {
                                toasts.show(&ctx, format!("Removed {name} from {deck_name}"));
                            } else {
                                toasts
                                    .show(&ctx, format!("{deck_name} now has {quantity}x {name}"));
                            }
                        }
                        Err(e) => toasts
                            .error(&ctx, format!("couldn't change {name} in {deck_name}: {e}")),
                    }
                    ctx.request_repaint();
                });
            }
        }
    }

    /// The menu entries for the card at `index`, if it exists.
    fn entries_for(&self, card: &CardRef) -> Option<Vec<Entry>> {
        let decks = self.editable_decks();
        let (deck, in_buy_list) = self.list_context(card);
        let commanders = self.deck_commanders();
        card.with(|c| {
            menu_entries(
                c,
                decks.as_deref(),
                deck.map(|d| d.0),
                commanders,
                in_buy_list,
            )
        })
    }

    /// The view the results list belongs to: the current view, or the one
    /// the card pages were opened from.
    fn results_view(&self) -> &View {
        match (&self.view, self.pages.first()) {
            (View::Card, Some(page)) => &page.back,
            (view, _) => view,
        }
    }

    /// For a card: the deck (id, name) it's listed in, and whether it's in
    /// the buy list. Only cards in the results list are either.
    fn list_context(&self, card: &CardRef) -> (Option<(u64, String)>, bool) {
        if !Arc::ptr_eq(&card.list, &self.results) {
            return (None, false);
        }
        match self.results_view() {
            View::Deck { id, name } => (Some((*id, name.clone())), false),
            View::BuyList => (None, true),
            _ => (None, false),
        }
    }

    /// The highlighted card: on a card page, its highlighted tile (or the
    /// card itself); otherwise in the grid.
    fn highlighted_card(&self) -> Option<CardRef> {
        match self.view {
            View::Card => self.pages.last().map(|p| p.highlighted()),
            View::Decks => None,
            _ => self.shown().get(self.card_cursor).map(|&index| CardRef {
                list: self.results.clone(),
                index,
            }),
        }
    }

    /// The deck list, if logged in (so the decks can be edited).
    /// How many commanders the deck in the results list has.
    fn deck_commanders(&self) -> usize {
        commanders_in(&self.results.lock().unwrap().cards)
    }

    fn editable_decks(&self) -> Option<Vec<DeckSummary>> {
        match (&*self.decks.lock().unwrap(), self.current_account()) {
            (DeckList::Loaded(list), Some(_)) => Some(list.clone()),
            _ => None,
        }
    }

    fn current_deck(&self) -> Option<u64> {
        match self.results_view() {
            View::Deck { id, .. } => Some(*id),
            _ => None,
        }
    }

    /// Indices of the cards shown (removed ones are hidden).
    fn shown(&self) -> Vec<usize> {
        let filter = match self.results_view() {
            View::Deck { .. } => self.deck_filter.as_deref(),
            _ => None,
        };
        let found = self.deck_search_filter();
        let results = self.results.lock().unwrap();
        (0..results.cards.len())
            .filter(|&i| {
                let card = &results.cards[i];
                !card.removed
                    && filter.is_none_or(|f| card.deck.as_ref().is_some_and(|d| d.section == f))
                    && deck_search::shows(&card.card, found.as_ref())
            })
            .collect()
    }

    /// The deck's sections in deck order, with how many cards each has.
    fn deck_sections(&self) -> Vec<(String, u32)> {
        let results = self.results.lock().unwrap();
        let mut sections: Vec<(String, u32)> = Vec::new();
        for deck in results
            .cards
            .iter()
            .filter(|c| !c.removed)
            .filter_map(|c| c.deck.as_ref())
        {
            match sections.iter_mut().find(|(s, _)| *s == deck.section) {
                Some((_, n)) => *n += deck.quantity,
                None => sections.push((deck.section.clone(), deck.quantity)),
            }
        }
        sections
    }

    /// Show only one section of the deck (None: all of it).
    pub(super) fn set_deck_filter(&mut self, filter: Option<String>) {
        if self.deck_filter != filter {
            self.deck_filter = filter;
            self.show_from_top();
        }
    }

    /// `]` / `[`: the next or previous section's filter, through "All".
    pub(super) fn cycle_deck_filter(&mut self, forward: bool) {
        let mut options: Vec<Option<String>> = vec![None];
        options.extend(self.deck_sections().into_iter().map(|(s, _)| Some(s)));
        let at = options
            .iter()
            .position(|o| *o == self.deck_filter)
            .unwrap_or(0);
        let next = if forward {
            (at + 1) % options.len()
        } else {
            (at + options.len() - 1) % options.len()
        };
        self.set_deck_filter(options[next].clone());
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        // What the search bar searches (Tab switches, in a deck).
        let mode = match self.results_view() {
            View::Deck { name, .. } if self.searching_deck() => {
                RichText::new(format!("Searching deck: {name}")).color(theme::accent())
            }
            _ => RichText::new("Searching Scryfall").weak(),
        };
        ui.label(mode.size(13.0));
        ui.add_space(2.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), BAR_HEIGHT),
            Layout::right_to_left(Align::Center),
            |ui| {
                let settings = ui
                    .add_sized(
                        [BAR_HEIGHT, BAR_HEIGHT],
                        egui::Button::new(icon(ICON_SETTINGS, 26.0)),
                    )
                    .on_hover_text("Settings");
                if settings.clicked() {
                    self.settings_open = true;
                    self.form_username = self.settings.archidekt_username.clone();
                    self.form_password.clear();
                }
                let guide = ui
                    .add_sized(
                        [BAR_HEIGHT, BAR_HEIGHT],
                        egui::Button::new(icon(ICON_SYNTAX, 24.0)),
                    )
                    .on_hover_text("Scryfall's search syntax guide");
                if guide.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(SYNTAX_GUIDE));
                }
                let buy_list = ui
                    .add_sized(
                        [BAR_HEIGHT, BAR_HEIGHT],
                        egui::Button::new(icon(ICON_BUY_LIST, 24.0))
                            .selected(self.view == View::BuyList),
                    )
                    .on_hover_text("Buy list");
                if buy_list.clicked() {
                    self.open_buy_list(ui.ctx());
                }
                let selected = matches!(self.view, View::Decks | View::Deck { .. });
                let decks = ui
                    .add_sized(
                        [BAR_HEIGHT * 2.4, BAR_HEIGHT],
                        egui::Button::new(icon_and_text(ui, ICON_DECKS, "Decks", 22.0))
                            .selected(selected),
                    )
                    .on_hover_text("Your Archidekt decks");
                if decks.clicked() {
                    self.show_decks(ui.ctx());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    self.search_box(ui)
                });
            },
        );
        ui.add_space(12.0);
    }

    fn search_box(&mut self, ui: &mut egui::Ui) {
        let vim = self.settings.vim_mode;
        let typing = !vim || self.vim.mode == Mode::Insert;
        let font = FontId::new(SEARCH_FONT_SIZE, FontFamily::Proportional);
        if typing && self.place_insert_cursor {
            // Entering insert mode: start where vim's cursor was.
            let mut state =
                egui::text_edit::TextEditState::load(ui.ctx(), self.search_id).unwrap_or_default();
            let at = egui::text::CCursor::new(self.vim.cursor);
            state
                .cursor
                .set_char_range(Some(egui::text_selection::CCursorRange::one(at)));
            state.store(ui.ctx(), self.search_id);
            self.focus_search = true;
            self.place_insert_cursor = false;
        }
        let deck_mode = self.searching_deck();
        let hint = if deck_mode {
            "Search this deck"
        } else {
            "Search Scryfall"
        };
        let edit = egui::TextEdit::singleline(&mut self.query)
            .id(self.search_id)
            .interactive(typing)
            .hint_text(RichText::new(hint).font(font.clone()))
            .font(font.clone())
            .margin(Vec2::new(16.0, 14.0))
            .desired_width(f32::INFINITY);
        let output = edit.show(ui);
        let response = output.response.response.clone();
        if response.has_focus()
            && let Some(range) = output.cursor_range
        {
            self.insert_cursor = range.primary.index.0;
            self.paint_block(ui, &output, self.insert_cursor, None, font);
        } else if !typing {
            // Normal and visual mode: vim's own cursor, and selection.
            if self.vim.mode == Mode::Visual || self.command.is_none() {
                let selection = self.vim.selection();
                self.paint_block(ui, &output, self.vim.cursor, selection, font);
            }
            // Clicking the box starts typing at the end.
            let click = ui.interact(
                response.rect,
                self.search_id.with("click"),
                egui::Sense::click(),
            );
            if click.clicked() {
                let end = self.query.chars().count();
                self.vim.insert_at(&self.query, end);
                self.place_insert_cursor = true;
            }
        }
        if typing && self.focus_search {
            response.request_focus();
            self.focus_search = false;
        }
        // The prompt from Settings, faintly at the right, while there's room
        // (it isn't added to deck searches).
        let prompt = self.settings.search_prompt.trim();
        if !deck_mode && !prompt.is_empty() {
            let note = format!("+ {prompt}");
            let galley = ui.painter().layout_no_wrap(
                note,
                FontId::new(18.0, FontFamily::Proportional),
                theme::text().gamma_multiply(0.45),
            );
            let text_end = output.galley_pos.x + output.galley.size().x + SEARCH_FONT_SIZE;
            let right = response.rect.right() - 16.0;
            if right - galley.size().x > text_end {
                let pos = egui::pos2(
                    right - galley.size().x,
                    response.rect.center().y - galley.size().y / 2.0,
                );
                ui.painter().galley(pos, galley, theme::text());
            }
        }
        // An invalid query (found while typing) gets a red border.
        let deck_error = deck_mode
            .then(|| {
                self.deck_matches
                    .lock()
                    .unwrap()
                    .error_for(&self.query)
                    .map(str::to_owned)
            })
            .flatten();
        let invalid = deck_error.is_some()
            || (!deck_mode
                && self
                    .results
                    .lock()
                    .unwrap()
                    .note
                    .as_ref()
                    .is_some_and(|n| n.invalid && n.query == self.full_query()));
        if let Some(reason) = &deck_error {
            response.clone().on_hover_text(reason);
        }
        if invalid {
            ui.painter().rect_stroke(
                response.rect,
                8.0,
                Stroke::new(2.0, theme::error()),
                egui::StrokeKind::Inside,
            );
        }
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if deck_mode {
                self.show_from_top();
            } else {
                self.start_search(ui.ctx(), Trigger::Enter);
            }
            if vim {
                // Straight to the cards.
                self.vim.leave_insert(&self.query, self.insert_cursor + 1);
            } else {
                // Keep typing without clicking back into the box.
                response.request_focus();
            }
        }
    }

    /// Paint a block cursor over the character at `at` (egui's own cursor is
    /// hidden by the theme), redrawing that character in the background
    /// colour so it shows through; and a visual-mode selection.
    fn paint_block(
        &self,
        ui: &egui::Ui,
        output: &egui::text_edit::TextEditOutput,
        at: usize,
        selection: Option<std::ops::Range<usize>>,
        font: FontId,
    ) {
        let pos = |i: usize| {
            output
                .galley
                .pos_from_cursor(egui::text::CCursor::new(i))
                .translate(output.galley_pos.to_vec2())
        };
        // text_clip_rect only spans the text, so would hide a cursor at the end.
        let painter = ui.painter().with_clip_rect(output.response.response.rect);
        if let Some(range) = selection {
            let (start, end) = (pos(range.start), pos(range.end));
            let rect = Rect::from_min_max(start.min, egui::pos2(end.max.x, end.max.y));
            painter.rect_filled(rect, 2.0, theme::accent().gamma_multiply(0.35));
        }
        let caret = pos(at);
        let under = self.query.chars().nth(at);
        // The font is monospaced, so any glyph gives the cell width.
        let width = ui
            .painter()
            .layout_no_wrap(under.unwrap_or(' ').to_string(), font.clone(), theme::bg())
            .size()
            .x;
        let block = Rect::from_min_size(caret.min, Vec2::new(width, caret.height()));
        painter.rect_filled(block, 2.0, theme::accent());
        if let Some(c) = under {
            painter.text(block.min, egui::Align2::LEFT_TOP, c, font, theme::bg());
        }
    }

    fn deck_list(&mut self, ui: &mut egui::Ui) {
        let logging_in = matches!(*self.login.lock().unwrap(), Login::LoggingIn);
        let decks = self.decks.lock().unwrap();
        let list = match &*decks {
            DeckList::Loaded(list) if !list.is_empty() => list.clone(),
            // Logging in loads the decks once it's done.
            DeckList::NotLoaded if logging_in => {
                ui.centered_and_justified(|ui| ui.add(egui::Spinner::new().size(32.0)));
                return;
            }
            DeckList::Loaded(_) => {
                return centered_message(ui, RichText::new("No decks found").weak());
            }
            DeckList::Loading => {
                ui.centered_and_justified(|ui| ui.add(egui::Spinner::new().size(32.0)));
                return;
            }
            DeckList::Failed(e) => {
                return centered_message(ui, RichText::new(e).color(theme::error()));
            }
            DeckList::NotLoaded => {
                drop(decks);
                ui.centered_and_justified(|ui| {
                    if ui
                        .button(RichText::new("Set your Archidekt account in Settings").size(18.0))
                        .clicked()
                    {
                        self.settings_open = true;
                    }
                });
                return;
            }
        };
        drop(decks);
        self.rate_decks(ui.ctx(), &list);

        let mut open = None;
        self.deck_cursor = self.deck_cursor.min(list.len() - 1);
        let vim = self.settings.vim_mode;
        let pointer_moved = self.pointer_moved;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (position, deck) in list.iter().enumerate() {
                    let frame = egui::Frame::new()
                        .fill(theme::bg_raised())
                        .stroke(Stroke::new(1.0, theme::border()))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(16, 12));
                    let inner = frame.show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let rating = self.ratings.get(deck.id);
                        let badge = ui
                            .horizontal(|ui| {
                                ui.label(
                                    RichText::new(&deck.name).size(20.0).color(theme::accent()),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    deck_bracket::badge(ui, rating.as_ref(), 14.0).map(|b| b.rect)
                                })
                                .inner
                            })
                            .inner;
                        let date = deck.updated_at.get(..10).unwrap_or(&deck.updated_at);
                        // Archidekt's own count includes boards like the
                        // maybeboard; the one worked out here doesn't.
                        let count = rating.as_ref().and_then(|r| r.cards).unwrap_or(deck.size);
                        let cards = if count == 1 { "card" } else { "cards" };
                        let mut details = format!("{count} {cards} · updated {date}");
                        if deck.private {
                            details.push_str(" · private");
                        }
                        ui.label(RichText::new(details).weak());
                        (badge, rating)
                    });
                    let (badge, rating) = &inner.inner;
                    let response = ui.interact(
                        inner.response.rect,
                        ui.scope_id().with(deck.id),
                        egui::Sense::click(),
                    );
                    if vim && response.hovered() && pointer_moved {
                        self.deck_cursor = position;
                    }
                    let highlighted = if vim {
                        position == self.deck_cursor
                    } else {
                        response.hovered()
                    };
                    if highlighted {
                        ui.painter().rect_stroke(
                            inner.response.rect,
                            8.0,
                            Stroke::new(if vim { 3.0 } else { 2.0 }, theme::accent()),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if highlighted && self.scroll_to_cursor {
                        ui.scroll_to_rect(inner.response.rect, None);
                        self.scroll_to_cursor = false;
                    }
                    if ui.clip_rect().intersects(inner.response.rect) {
                        self.targets
                            .push((Target::Deck(deck.clone()), inner.response.rect));
                    }
                    // The whole deck is the button, so show why it's in its
                    // bracket only while over the badge.
                    let over_badge = badge.is_some_and(|rect| {
                        ui.ctx()
                            .pointer_hover_pos()
                            .is_some_and(|pos| rect.contains(pos))
                    });
                    let response = if over_badge {
                        response.on_hover_ui(|ui| deck_bracket::explain(ui, rating.as_ref(), false))
                    } else {
                        response
                    };
                    if response.clicked() {
                        open = Some(deck.clone());
                    }
                    ui.add_space(8.0);
                }
            });
        if let Some(deck) = open {
            self.open_deck(ui.ctx(), &deck);
        }
    }

    fn deck_header(&mut self, ui: &mut egui::Ui, id: u64, name: &str) {
        let (count, total) = {
            let results = self.results.lock().unwrap();
            results
                .cards
                .iter()
                .filter(|c| !c.removed)
                .filter_map(|c| c.deck.as_ref().filter(|d| d.counts).map(|d| (c, d)))
                .fold((0, 0.0), |(n, t), (c, d)| {
                    (n + d.quantity, t + c.prices.value() * f64::from(d.quantity))
                })
        };
        ui.horizontal(|ui| {
            if ui.button(RichText::new("← Decks").size(16.0)).clicked() {
                self.view = View::Decks;
            }
            ui.add_space(8.0);
            ui.label(RichText::new(name).size(22.0).color(theme::accent()));
            if count > 0 {
                let cards = if count == 1 { "card" } else { "cards" };
                ui.label(
                    RichText::new(format!("{count} {cards} · {}", format_total(total))).weak(),
                );
            }
            self.bracket_label(ui, id);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Open on Archidekt").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                        "https://archidekt.com/decks/{id}"
                    )));
                }
                if count > 0 {
                    ui.add_space(12.0);
                    self.shop_buttons(ui);
                }
            });
        });
        ui.add_space(8.0);
        self.deck_filters(ui);
        ui.add_space(8.0);
    }

    /// A button per section of the deck, to show just that section.
    fn deck_filters(&mut self, ui: &mut egui::Ui) {
        let sections = self.deck_sections();
        if sections.len() < 2 {
            return;
        }
        let total: u32 = sections.iter().map(|(_, n)| n).sum();
        let mut options = vec![(None, format!("All {total}"))];
        options.extend(
            sections
                .into_iter()
                .map(|(s, n)| (Some(s.clone()), format!("{s} {n}"))),
        );
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (filter, label) in options {
                let selected = self.deck_filter == filter;
                let response = ui.add(egui::Button::selectable(
                    selected,
                    RichText::new(label).size(15.0),
                ));
                if response.clicked() {
                    chosen = Some(filter.clone());
                }
                self.targets.push((Target::Filter(filter), response.rect));
            }
        });
        if self.settings.vim_mode {
            ui.label(
                RichText::new("[ and ] to step through these")
                    .weak()
                    .size(12.0),
            );
        }
        if let Some(filter) = chosen {
            self.set_deck_filter(filter);
        }
    }

    fn results_grid(&mut self, ui: &mut egui::Ui) {
        let decks = self.editable_decks();
        let current_deck = self.current_deck();
        let commanders = self.deck_commanders();
        let in_buy_list = self.view == View::BuyList;
        let shown = self.shown();
        let results = self.results.clone();
        let mut results = results.lock().unwrap();
        self.restore_cursor(shown.len(), matches!(results.status, Status::Loading));
        if shown.is_empty() {
            let message = match &results.status {
                Status::Idle => return,
                Status::Loading => None,
                Status::Done if current_deck.is_some() && self.deck_search_filter().is_some() => {
                    Some(RichText::new("No cards in this deck match"))
                }
                Status::Done if current_deck.is_some() && self.deck_filter.is_some() => {
                    Some(RichText::new("No cards in this section"))
                }
                Status::Done if current_deck.is_some() => Some(RichText::new("This deck is empty")),
                Status::Done if in_buy_list => Some(RichText::new("Your buy list is empty")),
                Status::Done => Some(RichText::new("No cards matched")),
                Status::Error(e) => Some(RichText::new(e).color(theme::error())),
            };
            match message {
                Some(text) => centered_message(ui, text.weak()),
                None => {
                    ui.centered_and_justified(|ui| ui.add(egui::Spinner::new().size(32.0)));
                }
            }
            return;
        }
        // As many columns as fit, with the cards widened to fill the row.
        let width = ui.available_width() - ui.spacing().scroll.bar_width;
        let columns = ((width + GAP) / (MIN_CARD_WIDTH + GAP)).floor().max(1.0) as usize;
        let card_width =
            ((width - GAP * (columns - 1) as f32) / columns as f32).clamp(80.0, MAX_CARD_WIDTH);
        let card_size = Vec2::new(card_width, card_width * CARD_ASPECT);
        self.columns = columns;
        let rows = shown.len().div_ceil(columns);
        // The scroll area places rows (and sizes itself) by this, so it must
        // be what a row really takes, or the last rows can't be scrolled to:
        // last frame's measure, at this width; an estimate before that.
        let row_height = match self.grid_row {
            Some((width, height)) if width == card_size.x => height,
            _ => card_size.y + CAPTION_HEIGHT + GAP,
        };
        let mut measured: Option<f32> = None;
        let vim = self.settings.vim_mode;
        self.card_cursor = self.card_cursor.min(shown.len() - 1);
        let cursor = self.card_cursor;

        let mut area = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .content_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 6,
            });
        // Hovering moves the highlight, but only when the mouse moves, so a
        // resting pointer doesn't fight hjkl.
        let pointer_moved = self.pointer_moved;
        let mut hovered_position = None;
        if vim && std::mem::take(&mut self.scroll_to_cursor) {
            // Keep the highlighted card's row in view.
            // The scroll area puts the item spacing between rows.
            let pitch = row_height + ui.spacing().item_spacing.y;
            let top = (cursor / columns) as f32 * pitch;
            let mut offset = self.grid_offset;
            if top < offset || self.grid_view <= 0.0 {
                // (Before the first frame there's no height to fit within.)
                offset = top;
            } else if top + row_height > offset + self.grid_view {
                offset = top + row_height - self.grid_view;
            }
            area = area.vertical_scroll_offset(offset.max(0.0));
        }
        let mut action = None;
        let mut opened = None;
        let mut rects = Vec::new();
        // In vim mode the highlighted card; otherwise the one under the mouse.
        let hover_last_frame = self.hovered_card;
        let highlighted = |position: usize| {
            if vim {
                position == cursor
            } else {
                Some(position) == hover_last_frame
            }
        };
        // Only the rows on screen are laid out.
        let output = area.show_rows(ui, row_height, rows, |ui, visible| {
            for row in visible {
                let top = ui.cursor().top();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    let start = row * columns;
                    let end = (start + columns).min(shown.len());
                    for (position, &index) in shown.iter().enumerate().take(end).skip(start) {
                        let card = &mut results.cards[index];
                        let card_ref = CardRef {
                            list: self.results.clone(),
                            index,
                        };
                        let menu = TileMenu {
                            card: card_ref.clone(),
                            decks: decks.as_deref(),
                            current_deck,
                            commanders,
                            in_buy_list,
                        };
                        // Badges once the shops have been checked (in a deck,
                        // by opening a shop window).
                        let badges = if in_buy_list || current_deck.is_some() {
                            self.stock.badges(&card.card)
                        } else {
                            Vec::new()
                        };
                        let tile =
                            card_tile(ui, card, &menu, highlighted(position), card_size, &badges);
                        if tile.hovered {
                            hovered_position = Some(position);
                        }
                        if tile.action.is_some() {
                            action = tile.action;
                        }
                        if tile.clicked {
                            opened = Some(card_ref.clone());
                        }
                        if ui.clip_rect().intersects(tile.rect) {
                            rects.push((card_ref, tile.rect));
                        }
                    }
                });
                ui.add_space(GAP);
                let height = ui.cursor().top() - top;
                measured = Some(measured.map_or(height, |m: f32| m.max(height)));
            }
        });
        if let Some(height) = measured {
            // Only ever grows at a width, so rows of different heights (with
            // and without shop badges) don't make it flicker.
            let changed = self
                .grid_row
                .is_none_or(|(w, h)| w != card_size.x || height > h + 0.5);
            if changed {
                self.grid_row = Some((card_size.x, height));
                ui.ctx().request_repaint();
            }
        }
        self.grid_offset = output.state.clamped_offset().y;
        self.hovered_card = hovered_position;
        if vim
            && pointer_moved
            && let Some(position) = hovered_position
        {
            self.card_cursor = position;
        }
        self.grid_view = output.inner_rect.height();
        drop(results);
        for (card, rect) in rects {
            self.card_rects.push((card.clone(), rect));
            self.targets.push((Target::Card(card), rect));
        }
        if let Some(action) = action {
            self.handle(ui.ctx(), action);
        }
        if let Some(card) = opened {
            self.open_card_page(ui.ctx(), card);
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("settings"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(RichText::new("Settings").size(22.0).color(theme::accent()));
                ui.add_space(12.0);
                self.archidekt_settings(ui);
                section_break(ui);
                self.manaleak_settings(ui);
                section_break(ui);
                self.search_settings(ui);
                section_break(ui);
                self.appearance_settings(ui);
                section_break(ui);
                self.keyboard_settings(ui);
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        ui.close();
                    }
                });
            });
        if modal.should_close() {
            self.settings_open = false;
            self.focus_search = true;
        }
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        if let Err(e) = self.settings.save() {
            self.toasts
                .error(ctx, format!("couldn't save settings: {e}"));
        }
    }

    fn archidekt_settings(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "Archidekt");
        let logged_in = self.current_account().is_some();
        egui::Grid::new("archidekt")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Username");
                ui.add(
                    egui::TextEdit::singleline(&mut self.form_username)
                        .desired_width(320.0)
                        .margin(Vec2::new(8.0, 6.0)),
                );
                ui.end_row();
                ui.label("Password");
                ui.add(
                    egui::TextEdit::singleline(&mut self.form_password)
                        .password(true)
                        .hint_text(if logged_in {
                            "saved in your keyring"
                        } else {
                            "kept in your keyring"
                        })
                        .desired_width(320.0)
                        .margin(Vec2::new(8.0, 6.0)),
                );
                ui.end_row();
            });
        ui.add_space(4.0);
        hint(
            ui,
            "A username alone shows your public decks. \
             Log in to see private decks and add or remove cards.",
        );
        let login = match &*self.login.lock().unwrap() {
            Login::LoggedOut => None,
            Login::LoggingIn => Some(RichText::new("Logging in…").weak()),
            Login::LoggedIn(name) => Some(RichText::new(format!("Logged in as {name}"))),
            Login::Failed(e) => Some(RichText::new(e).color(theme::error())),
        };
        if let Some(text) = login {
            ui.add_space(4.0);
            ui.label(text);
        }
        ui.add_space(6.0);
        let logged_in = self.current_account().is_some();
        ui.horizontal(|ui| {
            let username = self.form_username.trim().to_owned();
            let label = if self.form_password.is_empty() {
                "Save"
            } else {
                "Log in"
            };
            let busy = matches!(*self.login.lock().unwrap(), Login::LoggingIn);
            if ui
                .add_enabled(!username.is_empty() && !busy, egui::Button::new(label))
                .clicked()
            {
                if self.form_password.is_empty() {
                    // Username only: public decks.
                    if username != self.settings.archidekt_username {
                        self.log_out(ui.ctx());
                    }
                    self.settings.archidekt_username = username;
                    self.save_settings(ui.ctx());
                    self.refresh_decks(ui.ctx());
                } else {
                    let password = std::mem::take(&mut self.form_password);
                    self.settings.archidekt_username = username.clone();
                    self.log_in(ui.ctx(), username, password);
                }
            }
            if logged_in && ui.button("Log out").clicked() {
                self.log_out(ui.ctx());
            }
        });
    }

    fn search_settings(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "Search");
        let prompt = ui.horizontal(|ui| {
            ui.label("Prompt");
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.search_prompt)
                    .hint_text("e.g. f:commander")
                    .desired_width(f32::INFINITY)
                    .margin(Vec2::new(8.0, 6.0)),
            )
        });
        if prompt.inner.changed() {
            self.save_settings(ui.ctx());
            if self.view == View::Search {
                // Redo the search with it, once typing pauses.
                self.query_changed_at = Some(std::time::Instant::now());
            }
        }
        ui.add_space(4.0);
        hint(
            ui,
            "Added to every search. For example f:commander hides cards that \
             aren't legal in Commander, and usd<5 hides pricey ones.",
        );
    }

    fn appearance_settings(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "Appearance");
        ui.horizontal(|ui| {
            ui.label("Theme");
            let current = theme::current().name;
            egui::ComboBox::from_id_salt("theme")
                .selected_text(current)
                .width(220.0)
                .show_ui(ui, |ui| {
                    for t in theme::THEMES {
                        let swatch = RichText::new("\u{25cf} ").color(t.accent);
                        let mut job = egui::text::LayoutJob::default();
                        swatch.append_to(
                            &mut job,
                            ui.style(),
                            egui::FontSelection::Default,
                            Align::Center,
                        );
                        RichText::new(t.name).append_to(
                            &mut job,
                            ui.style(),
                            egui::FontSelection::Default,
                            Align::Center,
                        );
                        if ui.selectable_label(t.name == current, job).clicked()
                            && t.name != current
                        {
                            theme::set(ui.ctx(), t.name);
                            self.settings.theme = t.name.to_owned();
                            self.save_settings(ui.ctx());
                        }
                    }
                });
        });
    }

    fn keyboard_settings(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "Keyboard");
        if ui
            .checkbox(&mut self.settings.vim_mode, "Vim mode")
            .changed()
        {
            self.save_settings(ui.ctx());
            self.vim.mode = Mode::Normal;
        }
        hint(
            ui,
            "i to type, Esc for normal mode, Ctrl-hjkl between cards, Enter for a \
             card's menu. Press ? (or F1) for every key.",
        );
    }
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(16.0)
            .strong()
            .color(theme::accent()),
    );
    ui.add_space(4.0);
}

fn section_break(ui: &mut egui::Ui) {
    ui.add_space(10.0);
    ui.separator();
    ui.add_space(10.0);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).weak().size(12.0));
}

fn centered_message(ui: &mut egui::Ui, text: RichText) {
    ui.centered_and_justified(|ui| ui.label(text.size(18.0)));
}

/// Fill `decks` with a user's decks: their own (private too) with an account.
async fn load_decks(
    client: &Client,
    account: Option<&Account>,
    username: &str,
    decks: &Mutex<DeckList>,
) {
    let listed = match account {
        Some(account) => account.decks().await,
        None => archidekt::list_decks(client, username).await,
    };
    *decks.lock().unwrap() = match listed {
        Ok(list) => DeckList::Loaded(list),
        Err(e) => DeckList::Failed(format!("couldn't load decks: {e}")),
    };
}

/// Record how loading the results ended.
fn finish(results: &Shared, ctx: &egui::Context, outcome: Result<Outcome>) {
    let mut r = results.lock().unwrap();
    match outcome {
        Ok(Outcome::Shown) => r.status = Status::Done,
        Ok(Outcome::Kept) => {}
        Err(e) => r.status = Status::Error(e.to_string()),
    }
    drop(r);
    ctx.request_repaint();
}

/// What a search did with the results.
enum Outcome {
    Shown,
    /// A search started by typing found nothing to show (see `Results::note`).
    Kept,
}

struct TileMenu<'a> {
    card: CardRef,
    /// The account's decks, if logged in.
    decks: Option<&'a [DeckSummary]>,
    /// The deck being viewed, if any.
    current_deck: Option<u64>,
    /// How many commanders that deck has.
    commanders: usize,
    /// Whether the buy list is being viewed.
    in_buy_list: bool,
}

/// What happened to a card tile this frame.
struct Tile {
    /// Where its image was drawn.
    rect: Rect,
    /// What its right-click menu asked for.
    action: Option<CardAction>,
    hovered: bool,
    /// Left-clicked: open its card page.
    clicked: bool,
}

/// Draw one card with its caption.
fn card_tile(
    ui: &mut egui::Ui,
    card: &mut CardView,
    menu: &TileMenu,
    highlighted: bool,
    size: Vec2,
    badges: &[(&'static str, String)],
) -> Tile {
    let mut action = None;
    let mut image_rect = Rect::NOTHING;
    let mut hovered = false;
    let mut clicked = false;
    ui.vertical(|ui| {
        ui.set_width(size.x);
        let response = if let Face::Ready(texture) = &card.faces[card.face] {
            ui.add(
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
                    .fit_to_exact_size(size)
                    .corner_radius(10.0)
                    .sense(egui::Sense::click()),
            )
        } else {
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 10.0, ui.visuals().faint_bg_color);
            if let Face::Failed = card.faces[card.face] {
                ui.put(rect, egui::Label::new(RichText::new("no image").weak()));
            } else {
                ui.put(rect, egui::Spinner::new());
            }
            response
        };
        image_rect = response.rect;

        let hover = format!(
            "{}\nClick for details · right-click for more",
            card.type_line
        );
        hovered = response.hovered();
        // Inside the image, so the scroll area never clips it.
        if highlighted {
            ui.painter().rect_stroke(
                response.rect,
                10.0,
                Stroke::new(3.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        let response = response.on_hover_text(hover);
        clicked = response.clicked();
        response.context_menu(|ui| {
            let entries = menu_entries(
                card,
                menu.decks,
                menu.current_deck,
                menu.commanders,
                menu.in_buy_list,
            );
            if let Some(choice) = card_menu(ui, &entries) {
                action = Some(CardAction {
                    card: menu.card.clone(),
                    choice,
                });
                ui.close();
            }
        });

        if card.card.game_changer {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                game_changer_mark(ui, 14.0);
                ui.add(
                    egui::Label::new(RichText::new(&card.name).color(theme::accent())).truncate(),
                );
            });
        } else {
            ui.add(egui::Label::new(RichText::new(&card.name).color(theme::accent())).truncate());
        }
        let price = card.prices.label();
        let caption = match (&card.caption, &card.deck) {
            (Some(caption), _) => caption.clone(),
            (None, Some(d)) => format!("{}x · {} · {price}", d.quantity, d.section),
            (None, None) => price,
        };
        if badges.is_empty() {
            ui.add(egui::Label::new(RichText::new(caption).weak()).truncate());
        } else {
            // The shops that have it in stock, after the caption.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (badge, about) in badges.iter().rev() {
                    shop::badge(ui, badge).on_hover_text(about);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(caption).weak()).truncate());
                });
            });
        }
    });
    Tile {
        rect: image_rect,
        action,
        hovered,
        clicked,
    }
}

/// What a card's menu offers: deck edits (in a deck, when logged in),
/// adding to decks, the buy list and Scryfall.
fn menu_entries(
    card: &CardView,
    decks: Option<&[DeckSummary]>,
    current_deck: Option<u64>,
    commanders: usize,
    in_buy_list: bool,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    let entry = |label: &str, kind| Entry {
        label: label.to_owned(),
        kind,
    };
    if let Some(deck) = &card.deck {
        if decks.is_some() {
            entries.push(entry(
                "Add one",
                EntryKind::Choice(Choice::SetQuantity(deck.quantity + 1)),
            ));
            if deck.quantity > 1 {
                entries.push(entry(
                    "Remove one",
                    EntryKind::Choice(Choice::SetQuantity(deck.quantity - 1)),
                ));
            }
            entries.push(entry(
                "Remove from deck",
                EntryKind::Choice(Choice::SetQuantity(0)),
            ));
            let commander =
                |make, replace| EntryKind::Choice(Choice::SetCommander { make, replace });
            if deck.section == COMMANDER {
                entries.push(entry("Remove as commander", commander(false, false)));
            } else if deck.counts && card.card.can_be_commander() {
                entries.push(entry("Make commander", commander(true, commanders > 0)));
                if commanders > 0 {
                    entries.push(entry("Add as second commander", commander(true, false)));
                }
            }
        } else {
            entries.push(entry("Log in from Settings to edit decks", EntryKind::Note));
        }
    }
    match decks {
        Some(decks) => {
            let others: Vec<(String, Choice)> = decks
                .iter()
                .filter(|d| Some(d.id) != current_deck)
                .map(|d| (d.name.clone(), Choice::AddToDeck(DeckRef::of(d))))
                .collect();
            let label = if card.deck.is_some() {
                "Add to another deck"
            } else {
                "Add to deck"
            };
            if !others.is_empty() {
                entries.push(entry(label, EntryKind::Submenu(others)));
            }
        }
        None if card.deck.is_none() => {
            entries.push(entry(
                "Log in from Settings to add to decks",
                EntryKind::Note,
            ));
        }
        None => {}
    }
    if in_buy_list {
        entries.push(entry(
            "Remove from buy list",
            EntryKind::Choice(Choice::RemoveFromBuyList),
        ));
    } else {
        entries.push(entry("Add to buy list", EntryKind::Choice(Choice::BuyList)));
    }
    entries.push(entry(
        "Open on Scryfall",
        EntryKind::Choice(Choice::OpenScryfall),
    ));
    entries
}

/// The section commanders are listed in (see `archidekt::Section`).
const COMMANDER: &str = "Commander";

/// How many cards in a deck's list are its commanders.
fn commanders_in(cards: &[CardView]) -> usize {
    cards
        .iter()
        .filter(|c| !c.removed && c.deck.as_ref().is_some_and(|d| d.section == COMMANDER))
        .count()
}

/// The right-click menu. Returns the choice made, if any.
fn card_menu(ui: &mut egui::Ui, entries: &[Entry]) -> Option<Choice> {
    let mut chosen = None;
    for entry in entries {
        match &entry.kind {
            EntryKind::Choice(choice) => {
                if ui.button(&entry.label).clicked() {
                    chosen = Some(choice.clone());
                }
            }
            EntryKind::Submenu(items) => {
                ui.menu_button(&entry.label, |ui| {
                    for (label, choice) in items {
                        if ui.button(label).clicked() {
                            chosen = Some(choice.clone());
                        }
                    }
                });
            }
            EntryKind::Note => {
                ui.label(RichText::new(&entry.label).weak());
            }
        }
    }
    chosen
}

/// The installed file for a font family name, via fontconfig, if its file
/// name starts with `file_prefix` (fc-match always answers with its closest
/// match, so check it's the right font).
fn font_file(family: &str, file_prefix: &str) -> Option<Vec<u8>> {
    let out = Command::new("fc-match")
        .args(["--format=%{file}", &format!("{family}:style=Regular")])
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    let file = PathBuf::from(String::from_utf8_lossy(&out.stdout).into_owned());
    if !file
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with(file_prefix))
    {
        eprintln!("{family} not found; using the default font");
        return None;
    }
    std::fs::read(&file)
        .map_err(|e| eprintln!("couldn't read {}: {e}", file.display()))
        .ok()
}

/// Use `FONT` for all text, ahead of egui's built-in fonts (kept as
/// fallbacks for any glyphs it lacks), and its proportional variant for
/// icons: in the monospace font, icons are wider than their one-cell advance
/// and spill to the right, so they can't be centred.
fn install_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let text = font_file(FONT, "JetBrainsMonoNerdFont-");
    let icons = font_file(ICON_FONT, "JetBrainsMonoNerdFontPropo-");
    if let Some(data) = text {
        fonts
            .font_data
            .insert(FONT.into(), Arc::new(egui::FontData::from_owned(data)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, FONT.into());
        }
    }
    let mut icon_fonts = fonts.families[&FontFamily::Proportional].clone();
    if let Some(data) = icons {
        fonts
            .font_data
            .insert(ICON_FONT.into(), Arc::new(egui::FontData::from_owned(data)));
        icon_fonts.insert(0, ICON_FONT.into());
    }
    fonts
        .families
        .insert(FontFamily::Name(ICON_FONT.into()), icon_fonts);
    ctx.set_fonts(fonts);
}

/// The bolt marking a game changer, with what that means on hover.
fn game_changer_mark(ui: &mut egui::Ui, size: f32) -> egui::Response {
    ui.label(icon(ICON_GAME_CHANGER, size).color(deck_bracket::colour(3)))
        .on_hover_text(
            "Game changer: on the official Commander list of cards that change games \
             most. A deck with 1 to 3 is bracket 3 or higher; with 4 or more, 4 or higher.",
        )
}

/// An icon followed by a label, for a button.
fn icon_and_text(ui: &egui::Ui, glyph: &str, label: &str, size: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for part in [
        icon(glyph, size),
        RichText::new(format!(" {label}")).size(size),
    ] {
        part.append_to(
            &mut job,
            ui.style(),
            egui::FontSelection::Default,
            Align::Center,
        );
    }
    job
}

/// An icon in the icon font (see `install_font`).
fn icon(glyph: &str, size: f32) -> RichText {
    RichText::new(glyph).font(FontId::new(size, FontFamily::Name(ICON_FONT.into())))
}

/// Turn Ctrl-C into Esc, before anything reads this frame's input, so it
/// leaves insert mode and closes menus, hints and dialogs the same way.
fn ctrl_c_is_escape(ctx: &egui::Context) {
    use egui::{Event, Key};
    ctx.input_mut(|input| {
        let is_ctrl_c = |e: &Event| match e {
            Event::Copy => true,
            Event::Key {
                key: Key::C,
                modifiers,
                ..
            } => modifiers.ctrl,
            _ => false,
        };
        let pressed = input.events.iter().any(|e| {
            matches!(e, Event::Copy)
                || matches!(e, Event::Key { key: Key::C, pressed: true, modifiers, .. } if modifiers.ctrl)
        });
        input.events.retain(|e| !is_ctrl_c(e));
        if pressed {
            input.events.push(Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    });
}

impl eframe::App for App {
    /// Take plain Tab for the search bar (see `on_tab`), unless a dialog,
    /// menu or the like is open, where it moves between fields as usual.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let ours = !self.welcome
            && !self.settings_open
            && !self.help_open
            && self.new_deck.is_none()
            && self.shop.is_none()
            && self.command.is_none()
            && self.hints.is_none()
            && self.key_menu.is_none()
            && self.view != View::Card;
        if !ours {
            return;
        }
        let is_tab = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::Tab, modifiers, .. } if !modifiers.any());
        self.tab_pressed |= raw_input.events.iter().any(
            |e| matches!(e, egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers, .. } if !modifiers.any()),
        );
        raw_input.events.retain(|e| !is_tab(e));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctrl_c_is_escape(&ctx);
        let pointer = ctx.input(|i| i.pointer.latest_pos());
        self.pointer_moved = pointer.is_some() && pointer != self.last_pointer;
        self.last_pointer = pointer;
        if std::mem::take(&mut self.search_on_start) {
            self.start_search(&ctx, Trigger::Enter);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
            self.help_open = !self.help_open;
        }
        self.end_deck_search_if_left(&ctx);
        if std::mem::take(&mut self.tab_pressed) {
            self.on_tab(&ctx);
        }
        self.track_place();
        if !self.welcome
            && !self.settings_open
            && !self.help_open
            && self.new_deck.is_none()
            && self.shop.is_none()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Num6))
        {
            self.switch_to_alternate(&ctx);
        }
        if self.settings.vim_mode {
            self.vim_input(&ctx);
        }
        self.search_as_you_type(&ctx);
        if self.settings.vim_mode {
        } else if !self.settings_open
            && !self.help_open
            && self.new_deck.is_none()
            && self.shop.is_none()
            && self.view == View::Card
            && ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.close_card_page();
        } else if !self.settings_open
            && !self.help_open
            && self.new_deck.is_none()
            && self.shop.is_none()
            && !self.welcome
            && ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            // With Settings open, Esc closes that instead (see `settings_window`).
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // The mouse's back button leaves a card page.
        if self.view == View::Card
            && ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1))
        {
            self.close_card_page();
        }
        // Left the card pages some other way (gd, typing a search, ...).
        if self.view != View::Card && !self.pages.is_empty() {
            self.pages.clear();
        }
        self.reload_changed_deck(&ctx);
        self.targets.clear();
        self.card_rects.clear();
        if self.welcome {
            egui::CentralPanel::default().show(ui, |ui| self.welcome(ui));
            self.settle_manaleak_login(&ctx);
            self.toasts.draw(&ctx, 0.0);
            return;
        }
        egui::Panel::top("search").show(ui, |ui| self.top_bar(ui));
        if self.settings.vim_mode {
            egui::Panel::bottom("status").show(ui, |ui| self.status_line(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| match self.view.clone() {
            View::Search => self.results_grid(ui),
            View::Decks => {
                self.deck_list_header(ui);
                self.deck_list(ui);
            }
            View::Deck { id, name } => {
                self.deck_header(ui, id, &name);
                self.results_grid(ui);
            }
            View::BuyList => {
                self.buy_list_header(ui);
                self.results_grid(ui);
            }
            View::Card => self.card_page(ui),
        });
        if self.settings.vim_mode {
            self.draw_hints(&ctx);
            self.draw_key_menu(&ctx);
        }
        if self.settings_open {
            self.settings_window(&ctx);
        }
        if self.help_open {
            self.help_window(&ctx);
        }
        if self.new_deck.is_some() {
            self.new_deck_window(&ctx);
        }
        if self.shop.is_some() {
            self.shop_window(&ctx);
        }
        self.settle_manaleak_login(&ctx);
        let status_bar = if self.settings.vim_mode { 30.0 } else { 0.0 };
        self.toasts.draw(&ctx, status_bar);
    }
}

#[derive(Deserialize)]
struct SearchPage {
    data: Vec<Card>,
    next_page: Option<String>,
    /// Parts of the query Scryfall ignored, e.g. a half-typed "id:q".
    #[serde(default)]
    warnings: Vec<String>,
}

/// Scryfall's error body, e.g. for a query it can't parse.
#[derive(Deserialize)]
struct ApiError {
    details: String,
}

/// Adds cards to the results and loads their images: downloaded (or read
/// from the cache), decoded at display size and uploaded, in the background.
struct Loader {
    client: Client,
    cache: PathBuf,
    results: Shared,
    ctx: egui::Context,
    generation: u64,
    downloads_allowed: Arc<Semaphore>,
    decodes_allowed: Arc<Semaphore>,
    width: u32,
    height: u32,
}

impl Loader {
    fn new(
        client: &Client,
        cache: &Path,
        results: &Shared,
        ctx: &egui::Context,
        generation: u64,
    ) -> Self {
        Loader {
            client: client.clone(),
            cache: cache.to_owned(),
            results: results.clone(),
            ctx: ctx.clone(),
            generation,
            downloads_allowed: Arc::new(Semaphore::new(DOWNLOAD_CONCURRENCY)),
            decodes_allowed: Arc::new(Semaphore::new(
                std::thread::available_parallelism().map_or(4, |n| n.get()),
            )),
            // Decode straight to the size cards are shown at, in physical pixels.
            width: (MAX_CARD_WIDTH * ctx.pixels_per_point()).ceil() as u32,
            height: (MAX_CARD_WIDTH * CARD_ASPECT * ctx.pixels_per_point()).ceil() as u32,
        }
    }

    /// Decode images for showing `width` points wide instead of grid size.
    fn with_width(mut self, width: f32) -> Self {
        let ppp = self.ctx.pixels_per_point();
        self.width = (width * ppp).ceil() as u32;
        self.height = (width * CARD_ASPECT * ppp).ceil() as u32;
        self
    }

    /// Add a card to the results, returning its index.
    fn push(&self, card: &Card, customise: impl FnOnce(&mut CardView)) -> usize {
        let mut view = CardView::of(card);
        customise(&mut view);
        let mut results = self.results.lock().unwrap();
        results.cards.push(view);
        results.cards.len() - 1
    }

    /// Queue loading each face of the card at `index`. Queued in result
    /// order, so the top of the grid fills first.
    fn load_images(&self, loads: &mut JoinSet<()>, index: usize, card: &Card) {
        for (face, url) in card.image_urls().into_iter().enumerate() {
            let path = self.cache.join(format!("{}-{face}.jpg", card.id));
            let url = url.to_owned();
            let (client, downloads_allowed, decodes_allowed, results, ctx) = (
                self.client.clone(),
                self.downloads_allowed.clone(),
                self.decodes_allowed.clone(),
                self.results.clone(),
                self.ctx.clone(),
            );
            let (generation, width, height) = (self.generation, self.width, self.height);
            loads.spawn(async move {
                let bytes = match tokio::fs::read(&path).await {
                    Ok(bytes) => Ok(bytes::Bytes::from(bytes)),
                    Err(_) => {
                        let _permit = downloads_allowed.acquire_owned().await.unwrap();
                        download(&client, &url, &path).await
                    }
                };
                let loaded = match bytes {
                    Ok(bytes) => {
                        let _permit = decodes_allowed.acquire_owned().await.unwrap();
                        let ctx = ctx.clone();
                        tokio::task::spawn_blocking(move || {
                            texture(&ctx, &path, &bytes, width, height)
                        })
                        .await
                        .map_err(|e| e.to_string().into())
                        .and_then(|r| r)
                    }
                    Err(e) => Err(e),
                };
                let state = match loaded {
                    Ok(texture) => Face::Ready(texture),
                    Err(e) => {
                        eprintln!("couldn't load {url}: {e}");
                        Face::Failed
                    }
                };
                let mut results = results.lock().unwrap();
                if results.generation == generation
                    && let Some(card) = results.cards.get_mut(index)
                {
                    card.faces[face] = state;
                }
                drop(results);
                ctx.request_repaint();
            });
        }
    }
}

/// Run a search, adding cards to the results page by page.
/// Run a search, adding cards to the results page by page. With
/// `generation` (Enter) the results were already cleared for it; without it
/// (typing) they're only replaced once the first page arrives, and a query
/// that's invalid or matches nothing leaves them alone with a note instead.
async fn search(
    client: &Client,
    cache: &Path,
    query: &str,
    results: &Shared,
    ctx: &egui::Context,
    generation: Option<u64>,
) -> Result<Outcome> {
    let typing = generation.is_none();
    let mut loader = generation.map(|g| Loader::new(client, cache, results, ctx, g));
    let keep = |text: String, invalid: bool| {
        results.lock().unwrap().note = Some(Note {
            query: query.to_owned(),
            text,
            invalid,
        });
        Ok(Outcome::Kept)
    };
    // Dropped (aborting any loads) if this search is aborted.
    let mut loads = JoinSet::new();
    let mut count = 0;
    let mut request = client
        .get(format!("{BASE}/cards/search"))
        .query(&[("q", query), ("order", "edhrec")]);

    loop {
        let res = request.send().await?;
        let status = res.status();
        if status == StatusCode::NOT_FOUND {
            // Scryfall returns 404 for "no matches".
            if typing && loader.is_none() {
                return keep("No cards match".into(), false);
            }
            break;
        }
        if !status.is_success() {
            let details = match res.json::<ApiError>().await {
                Ok(err) => err.details,
                Err(_) => format!("Scryfall returned {status}"),
            };
            if typing && loader.is_none() {
                return keep(details, true);
            }
            return Err(details.into());
        }
        let page: SearchPage = res.json().await?;
        if let Some(warning) = page.warnings.first() {
            // Part of the query was ignored: while typing that's most likely
            // a term still being written, so wait for a query that's whole.
            if typing && loader.is_none() {
                return keep(warning.clone(), true);
            }
            let mut r = results.lock().unwrap();
            if r.note.is_none() {
                r.note = Some(Note {
                    query: query.to_owned(),
                    text: warning.clone(),
                    invalid: true,
                });
            }
        }
        let loader = loader.get_or_insert_with(|| {
            // The first page of a search started by typing: replace the results.
            let mut r = results.lock().unwrap();
            r.generation += 1;
            r.cards.clear();
            r.status = Status::Loading;
            r.fresh = true;
            let generation = r.generation;
            drop(r);
            Loader::new(client, cache, results, ctx, generation)
        });

        for card in page.data.into_iter().take(MAX_CARDS - count) {
            count += 1;
            let index = loader.push(&card, |_| {});
            loader.load_images(&mut loads, index, &card);
        }
        ctx.request_repaint();

        match page.next_page {
            Some(next) if count < MAX_CARDS => request = client.get(next),
            _ => break,
        }
    }
    // Paging is done; the status can say so while images finish.
    results.lock().unwrap().status = Status::Done;
    ctx.request_repaint();
    loads.join_all().await;
    Ok(Outcome::Shown)
}

/// Decode a card image, shrink it to `width` x `height` and upload it.
fn texture(
    ctx: &egui::Context,
    path: &Path,
    bytes: &[u8],
    width: u32,
    height: u32,
) -> Result<egui::TextureHandle> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)?
        .resize(width, height, image::imageops::FilterType::Triangle)
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Ok(ctx.load_texture(path.to_string_lossy(), pixels, egui::TextureOptions::LINEAR))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card in a deck's section.
    fn in_deck(name: &str, type_line: &str, section: &str) -> CardView {
        let card: Card = serde_json::from_value(
            serde_json::json!({"id": name, "name": name, "type_line": type_line}),
        )
        .unwrap();
        let mut view = CardView::of(&card);
        view.deck = Some(InDeck {
            entry: EntryRef::sample(),
            quantity: 1,
            section: section.to_owned(),
            counts: true,
        });
        view
    }

    fn labels(card: &CardView, commanders: usize) -> Vec<String> {
        let decks = [DeckSummary::new(7, "Birds")];
        menu_entries(card, Some(&decks), Some(7), commanders, false)
            .into_iter()
            .map(|e| e.label)
            .collect()
    }

    #[test]
    fn commander_menu_entries() {
        let kykar = in_deck("Kykar", "Legendary Creature — Bird Wizard", "Creature");
        let commander = |labels: Vec<String>| -> Vec<String> {
            labels
                .into_iter()
                .filter(|l| l.contains("commander"))
                .collect()
        };
        // No commander yet.
        assert_eq!(commander(labels(&kykar, 0)), ["Make commander"]);
        // Replace the commander, or join it as a partner.
        assert_eq!(
            commander(labels(&kykar, 1)),
            ["Make commander", "Add as second commander"]
        );
        // Already the commander.
        let current = in_deck("Kykar", "Legendary Creature — Bird Wizard", COMMANDER);
        assert_eq!(commander(labels(&current, 1)), ["Remove as commander"]);
        // Not a card that can be a commander.
        let bolt = in_deck("Bolt", "Instant", "Instant");
        assert!(commander(labels(&bolt, 0)).is_empty());
        // In the sideboard.
        let mut sideboard = in_deck("Kykar", "Legendary Creature — Bird Wizard", "Sideboard");
        sideboard.deck.as_mut().unwrap().counts = false;
        assert!(commander(labels(&sideboard, 0)).is_empty());
        // Logged out: no edits at all.
        assert!(
            !menu_entries(&kykar, None, Some(7), 0, false)
                .iter()
                .any(|e| e.label.contains("commander"))
        );
    }

    #[test]
    fn counts_commanders() {
        let mut cards = vec![
            in_deck("Tymna", "Legendary Creature — Human Cleric", COMMANDER),
            in_deck("Thrasios", "Legendary Creature — Merfolk Wizard", COMMANDER),
            in_deck("Sol Ring", "Artifact", "Artifact"),
        ];
        assert_eq!(commanders_in(&cards), 2);
        cards[1].removed = true;
        assert_eq!(commanders_in(&cards), 1);
    }
}
