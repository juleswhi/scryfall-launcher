//! The shop windows: what Manaleak or Magic Madhouse has of each card on the
//! buy list or in a deck, with links to them, and a button that puts the ones
//! in stock in the cart (see `crate::manaleak` and `crate::madhouse` for how).
//! Also the stock cache behind them and the cards' ML/MM badges, and the
//! Manaleak part of Settings.

use super::{App, View, hint, section_title, theme};
use crate::{
    Card, madhouse,
    manaleak::Shop,
    settings::{self, Site},
    shops::{Check, Finder, Item, Offer, Store},
};
use eframe::egui::{self, Align, Layout, RichText, Vec2};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinHandle};

/// One lookup: None while looking.
type Lookup = Option<Result<Check, String>>;

/// The cards to buy (the buy list, once read, or a deck's).
type BuyList = Arc<Mutex<Option<Result<Vec<Arc<Card>>, String>>>>;

/// A line for a cart: the card's name, the shop, its copy and how many.
type CartLine = (String, Store, Offer, u32);

/// What each shop has of each card looked up this run, by Scryfall id.
pub(super) struct Stock {
    checks: Arc<Mutex<HashMap<(Store, String), Lookup>>>,
    finder: Option<Arc<Finder>>,
    /// How many lookups each shop gets at once.
    manaleak_limit: Arc<Semaphore>,
    madhouse_limit: Arc<Semaphore>,
}

impl Stock {
    pub(super) fn new(client: &reqwest::Client) -> Stock {
        Stock {
            checks: Arc::default(),
            finder: Finder::new(client).ok().map(Arc::new),
            manaleak_limit: Arc::new(Semaphore::new(2)),
            madhouse_limit: Arc::new(Semaphore::new(4)),
        }
    }

    pub(super) fn get(&self, store: Store, card: &Card) -> Lookup {
        self.checks
            .lock()
            .unwrap()
            .get(&(store, card.id.clone()))
            .cloned()
            .flatten()
    }

    /// The badges for a buy-list card: each shop that has it in stock, with
    /// a line about the copy for its hover text.
    pub(super) fn badges(&self, card: &Card) -> Vec<(&'static str, String)> {
        let checks = self.checks.lock().unwrap();
        Store::ALL
            .iter()
            .filter_map(|&store| match checks.get(&(store, card.id.clone())) {
                Some(Some(Ok(Check::Offer(offer)))) => Some((
                    store.badge(),
                    format!("{}: {}", store.name(), describe(offer)),
                )),
                _ => None,
            })
            .collect()
    }
}

/// e.g. "£0.40 · Innistrad Remastered · Mint / Near Mint".
fn describe(offer: &Offer) -> String {
    let mut parts = vec![pounds(offer.price)];
    if !offer.variant.is_empty() {
        parts.push(offer.variant.clone());
    }
    parts.push(offer.set.clone());
    if !offer.condition.is_empty() {
        parts.push(offer.condition.clone());
    }
    parts.join(" · ")
}

pub(super) struct ShopWindow {
    /// The shop it's about; None for the cheapest of both.
    store: Option<Store>,
    /// What's being bought: "Buy list" or the deck's name.
    title: String,
    /// The cards, once read.
    cards: BuyList,
    /// How many copies of each card (by Scryfall id) are wanted, where more
    /// than one (a deck's 4x).
    copies: HashMap<String, u32>,
    sending: Arc<Mutex<Sending>>,
    tasks: Vec<JoinHandle<()>>,
    /// Cards (by Scryfall id) unticked: left out of the cart.
    skipped: HashSet<String>,
}

impl Drop for ShopWindow {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[derive(Default)]
enum Sending {
    #[default]
    Idle,
    Busy {
        done: usize,
        total: usize,
    },
    Done {
        /// What was done, a line per shop.
        lines: Vec<String>,
        failures: Vec<String>,
    },
    Failed(String),
}

/// Checking the Manaleak login from Settings.
#[derive(Default)]
pub(super) enum ShopLogin {
    #[default]
    Idle,
    Checking,
    Saved,
    Failed(String),
}

impl App {
    /// Look up each card in each shop, unless it already has been.
    pub(super) fn check_stock(&self, ctx: &egui::Context, cards: &[Arc<Card>]) {
        let Some(finder) = &self.stock.finder else {
            return;
        };
        let mut checks = self.stock.checks.lock().unwrap();
        for card in cards {
            for store in Store::ALL {
                let key = (store, card.id.clone());
                if checks.contains_key(&key) {
                    continue;
                }
                checks.insert(key.clone(), None);
                let limit = match store {
                    Store::Manaleak => self.stock.manaleak_limit.clone(),
                    Store::MagicMadhouse => self.stock.madhouse_limit.clone(),
                };
                let (finder, all, card, ctx) = (
                    finder.clone(),
                    self.stock.checks.clone(),
                    card.clone(),
                    ctx.clone(),
                );
                self.runtime.spawn(async move {
                    let _permit = limit.acquire().await;
                    let check = finder.find(store, &card).await.map_err(|e| e.to_string());
                    all.lock().unwrap().insert(key, Some(check));
                    ctx.request_repaint();
                });
            }
        }
    }

    /// Forget what's known of these cards in a shop and look again.
    fn recheck(&self, ctx: &egui::Context, store: Store, cards: &[Arc<Card>]) {
        {
            let mut checks = self.stock.checks.lock().unwrap();
            for card in cards {
                checks.remove(&(store, card.id.clone()));
            }
        }
        self.check_stock(ctx, cards);
    }

    /// Open a shop's window (or, for None, the cheapest-of-both window) for
    /// the deck in view (its section, if filtered), or otherwise the buy list.
    pub(super) fn open_shop(&mut self, ctx: &egui::Context, store: Option<Store>) {
        if let View::Deck { name, .. } = self.results_view().clone() {
            let lines = self.deck_lines();
            let (cards, copies, skipped) = wanted(lines);
            self.shop = Some(ShopWindow {
                store,
                title: name,
                cards: Arc::new(Mutex::new(Some(Ok(cards)))),
                copies,
                sending: Arc::default(),
                tasks: Vec::new(),
                skipped,
            });
            return;
        }
        let cards: BuyList = Arc::default();
        let (client, cards2, ctx2) = (self.client.clone(), cards.clone(), ctx.clone());
        let task = self.runtime.spawn(async move {
            let list = crate::buylist::cards(&client)
                .await
                .map(|cards| cards.into_iter().map(Arc::new).collect())
                .map_err(|e| format!("couldn't read the buy list: {e}"));
            *cards2.lock().unwrap() = Some(list);
            ctx2.request_repaint();
        });
        self.shop = Some(ShopWindow {
            store,
            title: "Buy list".to_owned(),
            cards,
            copies: HashMap::new(),
            sending: Arc::default(),
            tasks: vec![task],
            skipped: HashSet::new(),
        });
    }

    /// Put offers in their shops' carts: Manaleak's first (logged in), then
    /// Magic Madhouse's (browser tabs).
    fn send_to_cart(&mut self, ctx: &egui::Context, offers: Vec<CartLine>) {
        let email = self.settings.manaleak_email.clone();
        let Some(window) = &mut self.shop else {
            return;
        };
        let (sending, ctx) = (window.sending.clone(), ctx.clone());
        let total = offers.len();
        *sending.lock().unwrap() = Sending::Busy { done: 0, total };
        let task = self.runtime.spawn(async move {
            let of = |store: Store| -> Vec<(String, Offer, u32)> {
                offers
                    .iter()
                    .filter(|(_, s, _, _)| *s == store)
                    .map(|(name, _, offer, n)| (name.clone(), offer.clone(), *n))
                    .collect()
            };
            let (manaleak, madhouse) = (of(Store::Manaleak), of(Store::MagicMadhouse));
            let progress = |offset: usize| {
                let (sending, ctx) = (sending.clone(), ctx.clone());
                move |done: usize| {
                    *sending.lock().unwrap() = Sending::Busy {
                        done: offset + done,
                        total,
                    };
                    ctx.request_repaint();
                }
            };
            let mut lines = Vec::new();
            let mut failures = Vec::new();
            if !manaleak.is_empty() {
                match fill_manaleak_cart(&email, &manaleak, progress(0)).await {
                    Ok((line, failed)) => {
                        lines.push(line);
                        failures.extend(failed);
                    }
                    Err(e) => failures.push(format!("Manaleak: {e}")),
                }
            }
            if !madhouse.is_empty() {
                lines.push(open_madhouse_links(&madhouse, progress(manaleak.len()), &ctx).await);
            }
            *sending.lock().unwrap() = if lines.is_empty() && !failures.is_empty() {
                Sending::Failed(failures.join("\n"))
            } else {
                Sending::Done { lines, failures }
            };
            ctx.request_repaint();
        });
        window.tasks.push(task);
    }

    pub(super) fn shop_window(&mut self, ctx: &egui::Context) {
        let Some(window) = &self.shop else {
            return;
        };
        let Some(store) = window.store else {
            return self.cheapest_window(ctx);
        };
        let cards = window.cards.lock().unwrap().clone();
        if let Some(Ok(cards)) = &cards {
            self.check_stock(ctx, cards);
        }
        let reading = cards.is_none();
        let (title, copies) = (window.title.clone(), window.copies.clone());
        let wanted = |card: &Card| copies.get(&card.id).copied().unwrap_or(1);
        let sending = window.sending.clone();
        let mut skipped = window.skipped.clone();
        let can_send = match store {
            Store::Manaleak => !self.settings.manaleak_email.is_empty() && self.manaleak_saved,
            Store::MagicMadhouse => true,
        };
        let mut send = None;
        let mut open = None;
        let mut recheck = false;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("shop"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(860.0);
                ui.label(
                    RichText::new(format!("{title} on {}", store.name()))
                        .size(22.0)
                        .color(theme::accent()),
                );
                ui.add_space(8.0);
                let cards = match &cards {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Reading the buy list…").weak());
                        });
                        None
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(theme::error()));
                        None
                    }
                    Some(Ok(cards)) if cards.is_empty() => {
                        ui.label(RichText::new(empty_note(&title)).weak());
                        None
                    }
                    Some(Ok(cards)) => Some(cards),
                };
                let lookups: Vec<(Arc<Card>, Lookup)> = cards
                    .map(|cards| {
                        cards
                            .iter()
                            .map(|card| (card.clone(), self.stock.get(store, card)))
                            .collect()
                    })
                    .unwrap_or_default();
                if !lookups.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(ui.ctx().content_rect().height() * 0.55)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Grid::new("shop-rows")
                                .num_columns(4)
                                .spacing([16.0, 8.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    for (card, lookup) in &lookups {
                                        let offered = matches!(lookup, Some(Ok(Check::Offer(_))));
                                        let n = wanted(card);
                                        name_cell(ui, card, n, offered, &mut skipped);
                                        shop_row(ui, store, card, n, lookup, &mut open);
                                        ui.end_row();
                                    }
                                });
                        });
                }
                ui.add_space(10.0);
                let in_stock: Vec<(&Arc<Card>, &Offer)> = lookups
                    .iter()
                    .filter_map(|(card, lookup)| match lookup {
                        Some(Ok(Check::Offer(offer))) => Some((card, offer)),
                        _ => None,
                    })
                    .collect();
                // Only the ticked ones go in the cart.
                let offers: Vec<(String, Offer, u32)> = in_stock
                    .iter()
                    .filter(|(card, _)| !skipped.contains(&card.id))
                    .map(|(card, offer)| {
                        (card.front_name().to_owned(), (*offer).clone(), wanted(card))
                    })
                    .collect();
                let checking = reading || lookups.iter().any(|(_, l)| l.is_none());
                if !lookups.is_empty() {
                    let total: f64 = offers.iter().map(|(_, o, n)| o.price * f64::from(*n)).sum();
                    let mut summary = format!("{} of {} in stock", in_stock.len(), lookups.len());
                    if offers.len() < in_stock.len() {
                        summary.push_str(&format!(" · {} ticked", offers.len()));
                    }
                    summary.push_str(&format!(" · {}", pounds(total)));
                    if checking {
                        summary.push_str(" so far");
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(summary).strong());
                        let ids = in_stock.iter().map(|(card, _)| card.id.clone());
                        tick_links(ui, ids, &mut skipped);
                    });
                }
                ui.add_space(6.0);
                let sending = sending.lock().unwrap();
                match &*sending {
                    Sending::Idle => match store {
                        Store::Manaleak if !can_send => hint(
                            ui,
                            "To add them to your Manaleak cart, add your Manaleak login in Settings.",
                        ),
                        Store::Manaleak => hint(
                            ui,
                            "Log out of manaleak.com in your browser first: this adds them to your \
                             account's cart, and they show up when you log back in.",
                        ),
                        Store::MagicMadhouse => hint(
                            ui,
                            "This opens a browser tab per card, each adding it to your Magic \
                             Madhouse cart (in that browser, logged in or not).",
                        ),
                    },
                    Sending::Busy { done, total } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!(
                                "Adding to your {} cart: {done} of {total}…",
                                store.name()
                            ));
                        });
                    }
                    Sending::Done { lines, failures } => done(ui, lines, failures),
                    Sending::Failed(e) => {
                        ui.label(RichText::new(e).color(theme::error()));
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let idle = matches!(*sending, Sending::Idle | Sending::Failed(_));
                    let count: u32 = offers.iter().map(|(_, _, n)| n).sum();
                    let label = format!("Add {count} to my {} cart", store.name());
                    let button = ui.add_enabled(
                        can_send && idle && !checking && !offers.is_empty(),
                        egui::Button::new(label),
                    );
                    if button.clicked() {
                        send = Some(offers.clone());
                    }
                    if checking {
                        ui.spinner();
                    } else if ui
                        .add_enabled(idle, egui::Button::new("Check again"))
                        .clicked()
                    {
                        recheck = true;
                    }
                    if ui.link(format!("Open {} cart ↗", store.name())).clicked() {
                        open = Some(store.cart_url());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if let Some(window) = &mut self.shop {
            window.skipped = skipped;
        }
        if let Some(url) = open {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        if modal.should_close() {
            self.shop = None;
            self.focus_search = true;
            return;
        }
        if recheck && let Some(Ok(cards)) = &cards {
            self.recheck(ctx, store, cards);
        }
        if let Some(offers) = send {
            let offers = offers
                .into_iter()
                .map(|(name, offer, n)| (name, store, offer, n))
                .collect();
            self.send_to_cart(ctx, offers);
        }
    }

    /// The cheapest-of-both window: for each card, the cheaper in-stock
    /// copy of the two shops', and a button that puts each in its shop's cart.
    fn cheapest_window(&mut self, ctx: &egui::Context) {
        let Some(window) = &self.shop else {
            return;
        };
        let cards = window.cards.lock().unwrap().clone();
        if let Some(Ok(cards)) = &cards {
            self.check_stock(ctx, cards);
        }
        let reading = cards.is_none();
        let (title, copies) = (window.title.clone(), window.copies.clone());
        let wanted = |card: &Card| copies.get(&card.id).copied().unwrap_or(1);
        let sending = window.sending.clone();
        let mut skipped = window.skipped.clone();
        let manaleak_ready = !self.settings.manaleak_email.is_empty() && self.manaleak_saved;
        let mut send = None;
        let mut open = None;
        let mut recheck = false;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("cheapest"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(900.0);
                ui.label(
                    RichText::new(format!("{title}: cheapest of Manaleak and Magic Madhouse"))
                        .size(22.0)
                        .color(theme::accent()),
                );
                ui.add_space(8.0);
                let cards = match &cards {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Reading the buy list…").weak());
                        });
                        None
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(theme::error()));
                        None
                    }
                    Some(Ok(cards)) if cards.is_empty() => {
                        ui.label(RichText::new(empty_note(&title)).weak());
                        None
                    }
                    Some(Ok(cards)) => Some(cards),
                };
                let rows: Vec<(Arc<Card>, [Lookup; 2])> = cards
                    .map(|cards| {
                        cards
                            .iter()
                            .map(|card| {
                                let lookups = Store::ALL.map(|store| self.stock.get(store, card));
                                (card.clone(), lookups)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let checking = reading || rows.iter().any(|(_, l)| l.iter().any(Option::is_none));
                // Each card's pick: the cheaper copy (Magic Madhouse on a tie:
                // no login needed).
                let picks: Vec<Option<(Store, Offer)>> = rows
                    .iter()
                    .map(|(_, lookups)| cheapest(lookups))
                    .collect();
                if !rows.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(ui.ctx().content_rect().height() * 0.55)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Grid::new("cheapest-rows")
                                .num_columns(5)
                                .spacing([16.0, 8.0])
                                .striped(true)
                                .show(ui, |ui| {
                                    for ((card, lookups), pick) in rows.iter().zip(&picks) {
                                        let n = wanted(card);
                                        name_cell(ui, card, n, pick.is_some(), &mut skipped);
                                        cheapest_row(ui, lookups, pick, n, &mut open);
                                        ui.end_row();
                                    }
                                });
                        });
                }
                ui.add_space(10.0);
                let picked = picks.iter().filter(|p| p.is_some()).count();
                let chosen: Vec<CartLine> = rows
                    .iter()
                    .zip(&picks)
                    .filter(|((card, _), _)| !skipped.contains(&card.id))
                    .filter_map(|((card, _), pick)| {
                        pick.as_ref().map(|(store, offer)| {
                            (card.front_name().to_owned(), *store, offer.clone(), wanted(card))
                        })
                    })
                    .collect();
                let at = |store: Store| chosen.iter().filter(move |(_, s, _, _)| *s == store);
                let cost = |(_, _, o, n): &CartLine| o.price * f64::from(*n);
                let at_manaleak = at(Store::Manaleak).count();
                if !rows.is_empty() {
                    let mut parts = Vec::new();
                    for store in Store::ALL {
                        let n = at(store).count();
                        if n > 0 {
                            let total: f64 = at(store).map(cost).sum();
                            parts.push(format!("{} {} {}", store.badge(), plural(n, "card"), pounds(total)));
                        }
                    }
                    let total: f64 = chosen.iter().map(cost).sum();
                    parts.push(format!("total {}", pounds(total)));
                    let missing = rows.len() - picked;
                    if missing > 0 && !checking {
                        parts.push(format!("{missing} in stock at neither"));
                    }
                    if chosen.len() < picked {
                        parts.push(format!("{} unticked", picked - chosen.len()));
                    }
                    let mut summary = parts.join(" · ");
                    if checking {
                        summary.push_str(" so far");
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(summary).strong());
                        let ids = rows
                            .iter()
                            .zip(&picks)
                            .filter(|(_, pick)| pick.is_some())
                            .map(|((card, _), _)| card.id.clone());
                        tick_links(ui, ids, &mut skipped);
                    });
                    // Say so when a shop couldn't be compared.
                    for (i, store) in Store::ALL.iter().enumerate() {
                        let failed: Vec<&String> = rows
                            .iter()
                            .filter_map(|(_, l)| match &l[i] {
                                Some(Err(e)) => Some(e),
                                _ => None,
                            })
                            .collect();
                        if let Some(e) = failed.first() {
                            ui.label(
                                RichText::new(format!(
                                    "Couldn't check {} for {} ({e}), so those are compared \
                                     without it. Check again later.",
                                    store.name(),
                                    plural(failed.len(), "card")
                                ))
                                .color(theme::error()),
                            );
                        }
                    }
                }
                ui.add_space(6.0);
                let blocked = at_manaleak > 0 && !manaleak_ready;
                let sending = sending.lock().unwrap();
                match &*sending {
                    Sending::Idle => {
                        if blocked {
                            hint(
                                ui,
                                &format!(
                                    "{} cheapest at Manaleak: add your Manaleak login in Settings \
                                     to put them in your cart.",
                                    if at_manaleak == 1 {
                                        "1 card is".to_owned()
                                    } else {
                                        format!("{at_manaleak} cards are")
                                    }
                                ),
                            );
                        } else if at_manaleak > 0 {
                            hint(
                                ui,
                                "Log out of manaleak.com in your browser first; log back in \
                                 afterwards to see the Manaleak cards in your cart.",
                            );
                        }
                        if at(Store::MagicMadhouse).count() > 0 {
                            hint(ui, "Magic Madhouse's cards each open a browser tab that adds them to the cart.");
                        }
                    }
                    Sending::Busy { done, total } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("Adding to your carts: {done} of {total}…"));
                        });
                    }
                    Sending::Done { lines, failures } => done(ui, lines, failures),
                    Sending::Failed(e) => {
                        ui.label(RichText::new(e).color(theme::error()));
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let idle = matches!(*sending, Sending::Idle | Sending::Failed(_));
                    let count: u32 = chosen.iter().map(|(_, _, _, n)| n).sum();
                    let label = format!("Add the cheapest {count} to my carts");
                    let button = ui.add_enabled(
                        idle && !checking && !blocked && !chosen.is_empty(),
                        egui::Button::new(label),
                    );
                    if button.clicked() {
                        send = Some(chosen.clone());
                    }
                    if checking {
                        ui.spinner();
                    } else if ui
                        .add_enabled(idle, egui::Button::new("Check again"))
                        .clicked()
                    {
                        recheck = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if let Some(window) = &mut self.shop {
            window.skipped = skipped;
        }
        if let Some(url) = open {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        if modal.should_close() {
            self.shop = None;
            self.focus_search = true;
            return;
        }
        if recheck && let Some(Ok(cards)) = &cards {
            for store in Store::ALL {
                self.recheck(ctx, store, cards);
            }
        }
        if let Some(chosen) = send {
            self.send_to_cart(ctx, chosen);
        }
    }

    /// The Manaleak part of Settings.
    pub(super) fn manaleak_settings(&mut self, ui: &mut egui::Ui) {
        section_title(ui, "Manaleak");
        egui::Grid::new("manaleak")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Email");
                ui.add(
                    egui::TextEdit::singleline(&mut self.form_manaleak_email)
                        .desired_width(320.0)
                        .margin(Vec2::new(8.0, 6.0)),
                );
                ui.end_row();
                ui.label("Password");
                ui.add(
                    egui::TextEdit::singleline(&mut self.form_manaleak_password)
                        .password(true)
                        .hint_text(if self.manaleak_saved {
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
        hint(ui, "Only needed to add the buy list to your Manaleak cart.");
        let status = match &*self.manaleak_login.lock().unwrap() {
            ShopLogin::Idle if self.manaleak_saved => Some(RichText::new("Login saved")),
            ShopLogin::Idle => None,
            ShopLogin::Checking => Some(RichText::new("Checking the login…").weak()),
            ShopLogin::Saved => Some(RichText::new("Logged in and saved")),
            ShopLogin::Failed(e) => Some(RichText::new(e).color(theme::error())),
        };
        if let Some(status) = status {
            ui.add_space(4.0);
            ui.label(status);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let email = self.form_manaleak_email.trim().to_owned();
            let busy = matches!(*self.manaleak_login.lock().unwrap(), ShopLogin::Checking);
            let ready = !email.is_empty() && !self.form_manaleak_password.is_empty() && !busy;
            if ui.add_enabled(ready, egui::Button::new("Log in")).clicked() {
                let password = std::mem::take(&mut self.form_manaleak_password);
                self.check_manaleak_login(ui.ctx(), email, password);
            }
            if self.manaleak_saved && ui.button("Forget").clicked() {
                settings::forget_password(Site::Manaleak, &self.settings.manaleak_email);
                self.manaleak_saved = false;
                *self.manaleak_login.lock().unwrap() = ShopLogin::Idle;
            }
        });
    }

    /// Try the login on Manaleak, and save it if it works.
    pub(super) fn check_manaleak_login(
        &mut self,
        ctx: &egui::Context,
        email: String,
        password: String,
    ) {
        *self.manaleak_login.lock().unwrap() = ShopLogin::Checking;
        // Kept in the settings once the check succeeds (`settle_manaleak_login`).
        self.pending_manaleak_email = Some(email.clone());
        let (login, ctx) = (self.manaleak_login.clone(), ctx.clone());
        let old = self.settings.manaleak_email.clone();
        self.runtime.spawn(async move {
            let outcome = async {
                Shop::new()?.log_in(&email, &password).await?;
                let (email2, password) = (email.clone(), password);
                tokio::task::spawn_blocking(move || {
                    if !old.is_empty() && old != email2 {
                        settings::forget_password(Site::Manaleak, &old);
                    }
                    settings::save_password(Site::Manaleak, &email2, &password)
                })
                .await??;
                crate::Result::Ok(())
            }
            .await;
            *login.lock().unwrap() = match outcome {
                Ok(()) => ShopLogin::Saved,
                Err(e) => ShopLogin::Failed(format!("couldn't log in to Manaleak: {e}")),
            };
            ctx.request_repaint();
        });
    }

    /// Once a login check succeeds, keep its email in the settings.
    pub(super) fn settle_manaleak_login(&mut self, ctx: &egui::Context) {
        if self.pending_manaleak_email.is_none() {
            return;
        }
        let outcome = match &*self.manaleak_login.lock().unwrap() {
            ShopLogin::Saved => Some(true),
            ShopLogin::Failed(_) => Some(false),
            _ => None,
        };
        match outcome {
            Some(true) => {
                self.settings.manaleak_email =
                    self.pending_manaleak_email.take().unwrap_or_default();
                self.manaleak_saved = true;
                self.save_settings(ctx);
            }
            Some(false) => self.pending_manaleak_email = None,
            None => {}
        }
    }
}

/// Log in to Manaleak and add each offer to the account's cart. Returns a
/// line saying what was done, and what couldn't be added.
async fn fill_manaleak_cart(
    email: &str,
    offers: &[(String, Offer, u32)],
    progress: impl Fn(usize),
) -> crate::Result<(String, Vec<String>)> {
    if email.is_empty() {
        return Err("add your Manaleak login in Settings".into());
    }
    let email2 = email.to_owned();
    let password =
        tokio::task::spawn_blocking(move || settings::load_password(Site::Manaleak, &email2))
            .await?
            .ok_or("no Manaleak password saved: add it in Settings")?;
    let shop = Shop::new()?;
    shop.log_in(email, &password).await?;
    let mut failures = Vec::new();
    let mut added = 0;
    for (i, (name, offer, copies)) in offers.iter().enumerate() {
        match shop.add(name, offer, *copies).await {
            Ok(()) => added += *copies as usize,
            Err(e) => failures.push(e.to_string()),
        }
        progress(i + 1);
    }
    let cart = shop.save().await?;
    Ok((
        format!(
            "Manaleak: added {} to your cart (now {cart}). Log in on manaleak.com to see them.",
            plural(added, "card")
        ),
        failures,
    ))
}

/// Open each offer's add-to-cart link in the browser, a moment apart so the
/// first can set up the cart the rest join. Returns a line saying so.
async fn open_madhouse_links(
    offers: &[(String, Offer, u32)],
    progress: impl Fn(usize),
    ctx: &egui::Context,
) -> String {
    let mut added = 0;
    for (i, (_, offer, copies)) in offers.iter().enumerate() {
        if let Item::MagicMadhouse { sku } = &offer.item {
            ctx.open_url(egui::OpenUrl::new_tab(madhouse::add_url(sku, *copies)));
            added += *copies as usize;
        }
        progress(i + 1);
        let pause = if i == 0 { 3000 } else { 1200 };
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
    format!(
        "Magic Madhouse: opened links for {} in your browser, each adding to the cart.",
        plural(added, "card")
    )
}

fn plural(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

/// What sending did.
fn done(ui: &mut egui::Ui, lines: &[String], failures: &[String]) {
    for line in lines {
        ui.label(line);
    }
    for failure in failures {
        ui.label(RichText::new(failure).color(theme::error()));
    }
}

/// The cheaper in-stock copy of the shops' (Magic Madhouse on a tie, as it
/// needs no login).
fn cheapest(lookups: &[Lookup; 2]) -> Option<(Store, Offer)> {
    Store::ALL
        .iter()
        .zip(lookups)
        .filter_map(|(store, lookup)| match lookup {
            Some(Ok(Check::Offer(offer))) => Some((*store, offer.clone())),
            _ => None,
        })
        .min_by(|(a_store, a), (b_store, b)| {
            a.price
                .total_cmp(&b.price)
                .then((*a_store == Store::Manaleak).cmp(&(*b_store == Store::Manaleak)))
        })
}

/// A shop's badge, as on the buy list's cards.
pub(super) fn badge(ui: &mut egui::Ui, text: &str) -> egui::Response {
    egui::Frame::new()
        .fill(theme::accent())
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(4, 0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .size(11.0)
                    .strong()
                    .color(theme::bg_dark()),
            )
        })
        .response
}

/// A row's first cell: the card's name, with a tick box (ticked unless the
/// card's in `skipped`) when there's a copy to put in the cart.
fn name_cell(
    ui: &mut egui::Ui,
    card: &Card,
    copies: u32,
    offered: bool,
    skipped: &mut HashSet<String>,
) {
    let name = if copies > 1 {
        format!("{copies}× {}", card.front_name())
    } else {
        card.front_name().to_owned()
    };
    let name = RichText::new(name).strong();
    if offered {
        let mut ticked = !skipped.contains(&card.id);
        if ui
            .checkbox(&mut ticked, name)
            .on_hover_text("Untick to leave it out of the cart")
            .changed()
        {
            if ticked {
                skipped.remove(&card.id);
            } else {
                skipped.insert(card.id.clone());
            }
        }
    } else {
        ui.horizontal(|ui| {
            // Lined up with the names that have tick boxes.
            ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
            ui.label(name.weak());
        });
    }
}

/// "tick all · untick all", for the cards with copies to add.
fn tick_links(ui: &mut egui::Ui, ids: impl Iterator<Item = String>, skipped: &mut HashSet<String>) {
    let ids: Vec<String> = ids.collect();
    if ids.is_empty() {
        return;
    }
    ui.add_space(12.0);
    if ui.small_button("tick all").clicked() {
        for id in &ids {
            skipped.remove(id);
        }
    }
    if ui.small_button("untick all").clicked() {
        skipped.extend(ids);
    }
}

/// The rest of a card's row in the cheapest window (after `name_cell`): the
/// pick (its shop's badge, the copy, the price), the other shop's price, and
/// a link.
fn cheapest_row(
    ui: &mut egui::Ui,
    lookups: &[Lookup; 2],
    pick: &Option<(Store, Offer)>,
    copies: u32,
    open: &mut Option<String>,
) {
    match pick {
        Some((store, offer)) => {
            ui.horizontal(|ui| {
                badge(ui, store.badge()).on_hover_text(store.name());
                let mut what = Vec::new();
                if !offer.variant.is_empty() {
                    what.push(offer.variant.clone());
                }
                what.push(offer.set.clone());
                if !offer.condition.is_empty() {
                    what.push(offer.condition.clone());
                }
                ui.label(what.join(" · "));
            });
            ui.label(RichText::new(price(offer.price, copies)).color(theme::accent()));
            // The other shop, for comparison.
            let other = Store::ALL
                .iter()
                .zip(lookups)
                .find(|(s, _)| *s != store)
                .map(|(s, lookup)| match lookup {
                    Some(Ok(Check::Offer(o))) => format!("{} {}", s.badge(), pounds(o.price)),
                    Some(Ok(_)) => format!("{} none", s.badge()),
                    Some(Err(e)) => format!("{} error: {e}", s.badge()),
                    None => format!("{} …", s.badge()),
                })
                .unwrap_or_default();
            let short: String = other.split(':').next().unwrap_or_default().to_owned();
            ui.label(RichText::new(short).weak()).on_hover_text(other);
            if ui.link("open ↗").clicked() {
                *open = Some(offer.url.clone());
            }
        }
        None => {
            let looking = lookups.iter().any(Option::is_none);
            if looking {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("looking…").weak());
                });
            } else if let Some((store, Some(Err(e)))) = Store::ALL
                .iter()
                .zip(lookups)
                .find(|(_, l)| matches!(l, Some(Err(_))))
            {
                ui.label(
                    RichText::new(format!("couldn't check {}: {e}", store.name()))
                        .color(theme::error()),
                );
            } else {
                ui.label(RichText::new("in stock at neither").weak());
            }
            ui.label("");
            ui.label("");
            ui.label("");
        }
    }
}

/// Prices are in pounds already.
fn pounds(amount: f64) -> String {
    format!("£{amount:.2}")
}

/// A copy's price, and the total for more than one: "£0.20", "4 × £0.20 = £0.80".
fn price(each: f64, copies: u32) -> String {
    if copies > 1 {
        format!(
            "{copies} × {} = {}",
            pounds(each),
            pounds(each * f64::from(copies))
        )
    } else {
        pounds(each)
    }
}

/// What a shop window says when there's nothing to buy.
fn empty_note(title: &str) -> String {
    if title == "Buy list" {
        "The buy list is empty.".to_owned()
    } else {
        format!("{title} has no cards to buy here.")
    }
}

/// A deck's cards to buy, from its (card, quantity) lines: each card once,
/// how many copies of each where more than one, and the basic lands, which
/// start unticked.
fn wanted(lines: Vec<(Arc<Card>, u32)>) -> (Vec<Arc<Card>>, HashMap<String, u32>, HashSet<String>) {
    let mut cards: Vec<Arc<Card>> = Vec::new();
    let mut copies: HashMap<String, u32> = HashMap::new();
    let mut basics = HashSet::new();
    for (card, n) in lines {
        let total = copies.entry(card.id.clone()).or_insert(0);
        if *total == 0 {
            if card.type_line.starts_with("Basic ") {
                basics.insert(card.id.clone());
            }
            cards.push(card);
        }
        *total += n.max(1);
    }
    copies.retain(|_, n| *n > 1);
    (cards, copies, basics)
}

/// The rest of a card's row (after `name_cell`): what the shop has, the
/// price and a link.
fn shop_row(
    ui: &mut egui::Ui,
    store: Store,
    card: &Card,
    copies: u32,
    lookup: &Lookup,
    open: &mut Option<String>,
) {
    let search = store.search_url(&card.name);
    let mut link = |ui: &mut egui::Ui, label: &str, url: String| {
        if ui.link(label).clicked() {
            *open = Some(url);
        }
    };
    match lookup {
        None => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("looking…").weak());
            });
            ui.label("");
            ui.label("");
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(theme::error()));
            ui.label("");
            link(ui, "search ↗", search);
        }
        Some(Ok(Check::NotFound)) => {
            ui.label(RichText::new("not listed").weak());
            ui.label("");
            link(ui, "search ↗", search);
        }
        Some(Ok(Check::OutOfStock)) => {
            ui.label(RichText::new("out of stock").weak());
            ui.label("");
            link(ui, "search ↗", search);
        }
        Some(Ok(Check::Offer(offer))) => {
            let mut what = Vec::new();
            if !offer.variant.is_empty() {
                what.push(offer.variant.clone());
            }
            what.push(offer.set.clone());
            if !offer.condition.is_empty() {
                what.push(offer.condition.clone());
            }
            ui.label(what.join(" · "));
            ui.label(RichText::new(price(offer.price, copies)).color(theme::accent()));
            link(ui, "open ↗", offer.url.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(price: f64) -> Lookup {
        Some(Ok(Check::Offer(Offer {
            variant: String::new(),
            set: String::new(),
            condition: String::new(),
            price,
            url: String::new(),
            item: Item::MagicMadhouse { sku: String::new() },
        })))
    }

    fn store(lookups: [Lookup; 2]) -> Option<Store> {
        cheapest(&lookups).map(|(store, _)| store)
    }

    #[test]
    fn deck_cards_to_buy() {
        let card = |id: &str, type_line: &str| -> Arc<Card> {
            Arc::new(
                serde_json::from_value(
                    serde_json::json!({"id": id, "name": id, "type_line": type_line}),
                )
                .unwrap(),
            )
        };
        let (cards, copies, skipped) = wanted(vec![
            (card("bolt", "Instant"), 4),
            (card("ring", "Artifact"), 1),
            (card("island", "Basic Land — Island"), 30),
            (card("bolt", "Instant"), 1),
        ]);
        let ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["bolt", "ring", "island"]);
        assert_eq!(copies.get("bolt"), Some(&5));
        assert_eq!(copies.get("ring"), None);
        assert_eq!(copies.get("island"), Some(&30));
        assert_eq!(skipped, HashSet::from(["island".to_owned()]));
        assert_eq!(price(0.2, 4), "4 × £0.20 = £0.80");
        assert_eq!(price(0.2, 1), "£0.20");
    }

    #[test]
    fn picks_the_cheaper_shop() {
        assert_eq!(store([offer(0.15), offer(0.40)]), Some(Store::Manaleak));
        assert_eq!(
            store([offer(3.60), offer(0.40)]),
            Some(Store::MagicMadhouse)
        );
        // A tie goes to Magic Madhouse (no login needed).
        assert_eq!(
            store([offer(1.00), offer(1.00)]),
            Some(Store::MagicMadhouse)
        );
        assert_eq!(
            store([Some(Ok(Check::OutOfStock)), offer(2.0)]),
            Some(Store::MagicMadhouse)
        );
        assert_eq!(
            store([offer(2.0), Some(Err("down".into()))]),
            Some(Store::Manaleak)
        );
        assert_eq!(store([Some(Ok(Check::NotFound)), None]), None);
    }
}
