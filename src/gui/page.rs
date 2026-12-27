//! The card page: one card shown large with its details and actions, the
//! cards EDHREC says are played with it, and its combos from Commander
//! Spellbook, and every printing of it. Opened from any card tile (click,
//! Enter or a hint label); Esc or Backspace goes back.

use super::{
    App, CardAction, CardRef, Entry, EntryKind, Face, Loader, Shared, Target, TileMenu, View,
    card_tile, empty_list, printings, theme,
};
use crate::vim::CardMove;
use crate::{
    Card, Identifier,
    combos::{self, Combo},
    edhrec, front_face, scryfall_collection,
};
use eframe::egui::{self, Align, Layout, Rect, RichText, Stroke, Vec2};
use std::sync::{Arc, Mutex};
use tokio::task::{JoinHandle, JoinSet};

/// How wide the card itself is drawn.
const BIG_WIDTH: f32 = 380.0;
/// Recommended cards.
const TILE_WIDTH: f32 = 150.0;
/// Cards in a combo.
const COMBO_TILE_WIDTH: f32 = 120.0;
const ICON_BACK: &str = "\u{f060}";

pub(super) struct CardPage {
    /// The view to go back to.
    pub(super) back: View,
    /// The card, in whichever list it was opened from (so its actions edit
    /// that list, e.g. a deck's quantities).
    main: CardRef,
    /// The same card decoded at page size.
    big: Shared,
    /// Recommended cards and combo pieces.
    cards: Shared,
    data: Arc<Mutex<PageData>>,
    /// The highlighted tile, by its place in `tiles`; None for the card itself.
    cursor: Option<usize>,
    /// Last frame's tiles, in the order drawn.
    tiles: Vec<(CardRef, Rect)>,
    main_rect: Rect,
    hovered: Option<Option<usize>>,
    scroll_to_cursor: bool,
    /// Scroll by this much next frame (j/k).
    scroll_by: f32,
    /// How far down the page is scrolled.
    offset: f32,
    /// Whether each section (see `Section`) is unfolded; all start folded.
    unfolded: [bool; 3],
    task: JoinHandle<()>,
    /// The printings' tiles, by index into `cards`, once the section has
    /// been unfolded (their images load then).
    printing_tiles: Option<Vec<usize>>,
    printings_task: Option<JoinHandle<()>>,
    /// Scroll the Printings heading into view next frame (after `P`).
    scroll_to_printings: bool,
}

/// The foldable sections below the card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Section {
    PlayedWith = 0,
    Combos = 1,
    Printings = 2,
}

impl Drop for CardPage {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(task) = &self.printings_task {
            task.abort();
        }
    }
}

impl CardPage {
    /// Fold or unfold a section.
    pub(super) fn toggle(&mut self, section: Section) {
        self.unfolded[section as usize] ^= true;
    }

    pub(super) fn highlighted(&self) -> CardRef {
        match self.cursor.and_then(|i| self.tiles.get(i)) {
            Some((card, _)) => card.clone(),
            None => self.main.clone(),
        }
    }

    /// Ctrl-hjkl, gg and G: left/right go through the tiles in order,
    /// up/down to the nearest tile above or below.
    pub(super) fn move_cursor(&mut self, movement: CardMove) {
        let count = self.tiles.len();
        if count == 0 {
            return;
        }
        let rect_of = |cursor: Option<usize>| match cursor {
            Some(i) => self.tiles[i].1,
            None => self.main_rect,
        };
        let vertical = |cursor: Option<usize>, down: bool| {
            let from = rect_of(cursor);
            let candidates = self.tiles.iter().enumerate().filter(|(_, (_, r))| {
                if down {
                    r.center().y > from.bottom() - 1.0
                } else {
                    r.center().y < from.top() + 1.0
                }
            });
            let best = candidates.min_by(|(_, (_, a)), (_, (_, b))| {
                let score = |r: &Rect| {
                    (r.center().y - from.center().y).abs() * 3.0
                        + (r.center().x - from.center().x).abs()
                };
                score(a).total_cmp(&score(b))
            });
            match best {
                Some((i, _)) => Some(i),
                // Nothing above the top row: back to the card itself.
                None if !down => None,
                None => cursor,
            }
        };
        let mut cursor = self.cursor;
        match movement {
            CardMove::Right(n) => {
                for _ in 0..n {
                    cursor = Some(cursor.map_or(0, |i| (i + 1).min(count - 1)));
                }
            }
            CardMove::Left(n) => {
                for _ in 0..n {
                    cursor = cursor.and_then(|i| i.checked_sub(1));
                }
            }
            CardMove::Down(n) => {
                for _ in 0..n {
                    cursor = vertical(cursor, true);
                }
            }
            CardMove::Up(n) => {
                for _ in 0..n {
                    cursor = vertical(cursor, false);
                }
            }
            CardMove::First => cursor = None,
            CardMove::Last => cursor = Some(count - 1),
        }
        self.cursor = cursor;
        self.scroll_to_cursor = true;
    }

    /// `P`: unfold the printings (or fold them away) and scroll to them.
    pub(super) fn show_printings(&mut self) {
        self.toggle(Section::Printings);
        self.scroll_to_printings = self.unfolded[Section::Printings as usize];
    }

    /// j/k: scroll the page.
    pub(super) fn scroll(&mut self, lines: f32) {
        self.scroll_by += lines * 120.0;
    }
}

#[derive(Default)]
enum Part<T> {
    #[default]
    Loading,
    /// The site has nothing for this card.
    Missing,
    Failed(String),
    Ready(T),
}

#[derive(Default)]
struct PageData {
    recs: Part<Recs>,
    combos: Part<ComboList>,
    /// Every printing, and whether there are more than were fetched.
    printings: Part<(Vec<Card>, bool)>,
}

struct Recs {
    kind: edhrec::Kind,
    num_decks: u64,
    potential_decks: Option<u64>,
    /// Section titles and their cards, by index into `CardPage::cards`.
    sections: Vec<(String, Vec<usize>)>,
}

struct ComboList {
    /// Each combo, with its other cards: an index into `CardPage::cards`,
    /// or just the name if Scryfall didn't know it.
    combos: Vec<(Combo, Vec<Result<usize, String>>)>,
    more: bool,
}

/// Fetch everything below the card: EDHREC and Commander Spellbook at once,
/// then every card they mention from Scryfall in one go.
async fn load(
    client: reqwest::Client,
    loader: Loader,
    card: Arc<Card>,
    data: Arc<Mutex<PageData>>,
) {
    let name = card.name.clone();
    let (recs, combos) = tokio::join!(
        edhrec::fetch(&client, &name, card.can_be_commander()),
        combos::fetch(&client, &name)
    );
    // A commander's recommendations must be in its colour identity.
    let identity = match &recs {
        Ok(Some(r)) if r.kind == edhrec::Kind::Commander => Some(card.color_identity.clone()),
        _ => None,
    };
    let this = front_face(&name).to_lowercase();
    let mut names: Vec<String> = Vec::new();
    let mut want = |n: &str| {
        let n = front_face(n).to_owned();
        if n.to_lowercase() != this && !names.contains(&n) {
            names.push(n);
        }
    };
    if let Ok(Some(recs)) = &recs {
        recs.sections
            .iter()
            .flat_map(|s| &s.cards)
            .for_each(|c| want(&c.name));
    }
    if let Ok(combos) = &combos {
        combos
            .combos
            .iter()
            .flat_map(|c| &c.cards)
            .for_each(|c| want(c));
    }
    let identifiers = names.iter().map(|name| Identifier::Name { name }).collect();
    let found = match scryfall_collection(&client, identifiers).await {
        Ok(found) => found,
        Err(e) => {
            let mut data = data.lock().unwrap();
            data.recs = Part::Failed(format!("couldn't look the cards up on Scryfall: {e}"));
            data.combos = Part::Failed(format!("couldn't look the cards up on Scryfall: {e}"));
            loader.ctx.request_repaint();
            return;
        }
    };
    // Captions come from EDHREC, where there's one.
    let caption = |card: &Card| {
        recs.as_ref().ok().and_then(Option::as_ref).and_then(|r| {
            r.sections
                .iter()
                .flat_map(|s| &s.cards)
                .find(|c| front_face(&c.name).eq_ignore_ascii_case(card.front_name()))
                .map(|c| c.stat.clone())
        })
    };
    // Recommendations get EDHREC's numbers under them; combo pieces, their
    // price, so a card in both is listed twice.
    let mut loads = JoinSet::new();
    let mut recommended: Vec<(String, usize)> = Vec::new();
    let mut pieces: Vec<(String, usize)> = Vec::new();
    for card in &found {
        let name = card.front_name().to_lowercase();
        let fits = identity.as_ref().is_none_or(|i| card.fits_identity(i));
        if fits && let Some(caption) = caption(card) {
            let index = loader.push(card, |view| view.caption = Some(caption));
            loader.load_images(&mut loads, index, card);
            recommended.push((name.clone(), index));
        }
        let in_combo = combos.as_ref().is_ok_and(|list| {
            list.combos
                .iter()
                .flat_map(|c| &c.cards)
                .any(|c| front_face(c).to_lowercase() == name)
        });
        if in_combo {
            let index = loader.push(card, |_| {});
            loader.load_images(&mut loads, index, card);
            pieces.push((name, index));
        }
    }
    let find = |list: &[(String, usize)], name: &str| {
        let name = front_face(name).to_lowercase();
        list.iter().find(|(n, _)| *n == name).map(|(_, i)| *i)
    };
    {
        let mut data = data.lock().unwrap();
        data.recs = match recs {
            Ok(Some(recs)) => Part::Ready(Recs {
                kind: recs.kind,
                num_decks: recs.num_decks,
                potential_decks: recs.potential_decks,
                sections: recs
                    .sections
                    .iter()
                    .map(|s| {
                        let cards = s.cards.iter().filter_map(|c| find(&recommended, &c.name));
                        (s.title.clone(), cards.collect())
                    })
                    .collect(),
            }),
            Ok(None) => Part::Missing,
            Err(e) => Part::Failed(format!("couldn't load from EDHREC: {e}")),
        };
        data.combos = match combos {
            Ok(list) if list.combos.is_empty() => Part::Missing,
            Ok(list) => Part::Ready(ComboList {
                more: list.more,
                combos: list
                    .combos
                    .into_iter()
                    .map(|combo| {
                        let pieces = combo
                            .cards
                            .iter()
                            .filter(|c| front_face(c).to_lowercase() != this)
                            .map(|c| find(&pieces, c).ok_or_else(|| c.clone()))
                            .collect();
                        (combo, pieces)
                    })
                    .collect(),
            }),
            Err(e) => Part::Failed(format!("couldn't load from Commander Spellbook: {e}")),
        };
    }
    loader.ctx.request_repaint();
    loads.join_all().await;
}

impl App {
    /// Once the Printings section is first unfolded, add the printings'
    /// tiles and load their images.
    fn load_printing_images(&mut self, ctx: &egui::Context, card: &Card) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        if !page.unfolded[Section::Printings as usize] || page.printing_tiles.is_some() {
            return;
        }
        let printings = match &page.data.lock().unwrap().printings {
            Part::Ready((list, _)) => list.clone(),
            _ => return,
        };
        let loader = Loader::new(&self.client, &self.cache, &page.cards, ctx, 0);
        let indices: Vec<usize> = printings
            .iter()
            .map(|p| {
                let caption = printings::caption(p, card);
                loader.push(p, |view| view.caption = Some(caption))
            })
            .collect();
        page.printing_tiles = Some(indices.clone());
        page.printings_task = Some(self.runtime.spawn(async move {
            let mut loads = JoinSet::new();
            for (index, printing) in indices.into_iter().zip(&printings) {
                loader.load_images(&mut loads, index, printing);
            }
            loads.join_all().await;
        }));
    }

    /// Show a card's page. For the card whose page is already showing, open
    /// its actions menu instead.
    pub(super) fn open_card_page(&mut self, ctx: &egui::Context, card: CardRef) {
        if self.view == View::Card
            && let Some(page) = self.pages.last()
            && card.is(&page.main)
        {
            return self.open_key_menu(card);
        }
        let Some(full) = card.with(|c| c.card.clone()) else {
            return;
        };
        let big = empty_list();
        let big_loader = Loader::new(&self.client, &self.cache, &big, ctx, 0).with_width(BIG_WIDTH);
        let index = big_loader.push(&full, |_| {});
        let cards = empty_list();
        let loader = Loader::new(&self.client, &self.cache, &cards, ctx, 0);
        let data = Arc::new(Mutex::new(PageData::default()));
        let (client, card2, data2) = (self.client.clone(), full.clone(), data.clone());
        let task = self.runtime.spawn(async move {
            let mut loads = JoinSet::new();
            big_loader.load_images(&mut loads, index, &full);
            let ctx = loader.ctx.clone();
            let printings = async {
                let found = printings::fetch(&client, &card2).await;
                data2.lock().unwrap().printings = match found {
                    Ok((list, _)) if list.is_empty() => Part::Missing,
                    Ok(found) => Part::Ready(found),
                    Err(e) => Part::Failed(format!("couldn't load from Scryfall: {e}")),
                };
                ctx.request_repaint();
            };
            tokio::join!(
                load(client.clone(), loader, card2.clone(), data2.clone()),
                printings
            );
            loads.join_all().await;
        });
        self.key_menu = None;
        self.hints = None;
        let back = std::mem::replace(&mut self.view, View::Card);
        self.pages.push(CardPage {
            back,
            main: card,
            big,
            cards,
            data,
            cursor: None,
            tiles: Vec::new(),
            main_rect: Rect::NOTHING,
            hovered: None,
            scroll_to_cursor: false,
            scroll_by: 0.0,
            offset: 0.0,
            unfolded: [false; 3],
            task,
            printing_tiles: None,
            printings_task: None,
            scroll_to_printings: false,
        });
    }

    /// Back to where the page was opened from.
    /// `n` / `p` on a card page: swap it for the page of the next or previous
    /// card in the list it was opened from (keeping the list's highlight on
    /// it, and which sections are unfolded).
    pub(super) fn step_card_page(&mut self, ctx: &egui::Context, forward: bool) {
        let Some(page) = self.pages.last() else {
            return;
        };
        let main = page.main.clone();
        let unfolded = page.unfolded;
        let next = if Arc::ptr_eq(&main.list, &self.results) {
            // The grid's order (filters applied, removed cards skipped).
            let shown = self.shown();
            let Some(at) = shown.iter().position(|&i| i == main.index) else {
                return;
            };
            let to = if forward {
                at + 1
            } else {
                match at.checked_sub(1) {
                    Some(to) => to,
                    None => return,
                }
            };
            let Some(&index) = shown.get(to) else {
                return;
            };
            self.card_cursor = to;
            self.scroll_to_cursor = true;
            index
        } else {
            let len = main.list.lock().unwrap().cards.len();
            let to = if forward {
                main.index + 1
            } else {
                match main.index.checked_sub(1) {
                    Some(to) => to,
                    None => return,
                }
            };
            if to >= len {
                return;
            }
            to
        };
        self.close_card_page();
        self.open_card_page(
            ctx,
            CardRef {
                list: main.list,
                index: next,
            },
        );
        if let Some(page) = self.pages.last_mut() {
            page.unfolded = unfolded;
        }
    }

    pub(super) fn close_card_page(&mut self) {
        if let Some(mut page) = self.pages.pop() {
            // (CardPage has a Drop, so `back` is swapped out, not moved.)
            self.view = std::mem::replace(&mut page.back, View::Search);
        }
    }

    pub(super) fn card_page(&mut self, ui: &mut egui::Ui) {
        let Some(page) = self.pages.last() else {
            self.view = View::Search;
            return;
        };
        let main = page.main.clone();
        let entries = self.entries_for(&main).unwrap_or_default();
        let (deck, _) = self.list_context(&main);
        let decks = self.editable_decks();
        let vim = self.settings.vim_mode;
        let pointer_moved = self.pointer_moved;
        let Some((card, prices, in_deck)) = main.with(|c| {
            (
                c.card.clone(),
                c.prices.label(),
                c.deck.as_ref().map(|d| (d.quantity, d.section.clone())),
            )
        }) else {
            self.close_card_page();
            return;
        };

        self.load_printing_images(ui.ctx(), &card);
        let page = self.pages.last_mut().unwrap();
        let highlighted = |page: &CardPage, at: Option<usize>| {
            if vim {
                page.cursor == at
            } else {
                page.hovered == Some(at)
            }
        };
        let mut out = PageOutput::default();
        let mut area = egui::ScrollArea::vertical()
            .id_salt(("card-page", Arc::as_ptr(&page.big) as usize))
            .auto_shrink(false);
        if page.scroll_by != 0.0 {
            area = area.vertical_scroll_offset((page.offset + page.scroll_by).max(0.0));
            page.scroll_by = 0.0;
        }
        let output = area.show(ui, |ui| {
            ui.add_space(4.0);
            if ui
                .button(RichText::new(format!("{ICON_BACK}  Back")).size(15.0))
                .on_hover_text("Esc or Backspace")
                .clicked()
            {
                out.back = true;
            }
            ui.add_space(10.0);

            // The card and its details.
            ui.horizontal_top(|ui| {
                let width = BIG_WIDTH.min(ui.available_width() * 0.45);
                let size = Vec2::new(width, width * super::CARD_ASPECT);
                let mut big = page.big.lock().unwrap();
                let shown = &mut big.cards[0];
                let response = match &shown.faces[shown.face] {
                    Face::Ready(texture) => ui.add(
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(texture))
                            .fit_to_exact_size(size)
                            .corner_radius(16.0)
                            .sense(egui::Sense::click()),
                    ),
                    face => {
                        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                        ui.painter()
                            .rect_filled(rect, 16.0, ui.visuals().faint_bg_color);
                        if let Face::Failed = face {
                            ui.put(rect, egui::Label::new(RichText::new("no image").weak()));
                        } else {
                            ui.put(rect, egui::Spinner::new().size(32.0));
                        }
                        response
                    }
                };
                page.main_rect = response.rect;
                out.rects.push((main.clone(), response.rect));
                if highlighted(page, None) {
                    ui.painter().rect_stroke(
                        response.rect,
                        16.0,
                        Stroke::new(3.0, theme::accent()),
                        egui::StrokeKind::Inside,
                    );
                }
                if response.hovered() {
                    out.hovered = Some(None);
                }
                let flips = shown.faces.len() > 1;
                if flips {
                    let response = response.on_hover_text("Click to flip");
                    if response.clicked() {
                        shown.face = (shown.face + 1) % shown.faces.len();
                    }
                }
                drop(big);
                if page.scroll_to_cursor && page.cursor.is_none() {
                    ui.scroll_to_rect(page.main_rect, None);
                }

                ui.add_space(24.0);
                ui.vertical(|ui| {
                    details(ui, &card, &prices);
                    ui.add_space(8.0);
                    if let Some((quantity, section)) = &in_deck
                        && let Some((_, deck_name)) = &deck
                    {
                        ui.label(RichText::new(format!(
                            "{quantity}x in {deck_name} · {section}"
                        )));
                    }
                    if let Part::Ready(recs) = &page.data.lock().unwrap().recs {
                        let decks = edhrec::thousands(recs.num_decks);
                        let text = match (recs.kind, recs.potential_decks) {
                            (edhrec::Kind::Commander, _) => {
                                format!("On EDHREC: the commander of {decks} decks")
                            }
                            (edhrec::Kind::Card, Some(potential)) => format!(
                                "On EDHREC: in {decks} decks, {} of those that could play it",
                                edhrec::percent(recs.num_decks as f64 / potential as f64)
                            ),
                            (edhrec::Kind::Card, None) => format!("On EDHREC: in {decks} decks"),
                        };
                        ui.label(RichText::new(text).weak());
                    }
                    ui.add_space(12.0);
                    actions(ui, &entries, &card, &mut out);
                    if vim {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "Enter: actions · Ctrl-hjkl: cards below · j/k: scroll · \
                                 P: printings · ga/gr (Ctrl-a/x): quick add/remove · Esc: back",
                            )
                            .weak()
                            .size(12.0),
                        );
                    }
                });
            });

            let mut tiles = Vec::new();
            let data = page.data.lock().unwrap();

            // Every printing.
            ui.add_space(24.0);
            let summary = match &data.printings {
                Part::Loading => None,
                Part::Missing => Some("none found".to_owned()),
                Part::Failed(_) => Some("couldn't load".to_owned()),
                Part::Ready((list, more)) => {
                    let more = if *more { "+" } else { "" };
                    Some(format!("{}{more}", plural(list.len(), "printing")))
                }
            };
            let open = page.unfolded[Section::Printings as usize];
            let heading_top = ui.cursor().top();
            section_heading(
                ui,
                Section::Printings,
                open,
                summary,
                "Scryfall",
                &printings::site_url(&card),
                &mut out,
            );
            if page.scroll_to_printings {
                let rect = Rect::from_x_y_ranges(ui.max_rect().x_range(), heading_top..=ui.cursor().top());
                ui.scroll_to_rect(rect, Some(Align::TOP));
                page.scroll_to_printings = false;
            }
            match &data.printings {
                _ if !open => {}
                Part::Loading => loading(ui, "Asking Scryfall…"),
                Part::Missing => note(ui, "Scryfall has no printings of this card."),
                Part::Failed(e) => error(ui, e),
                Part::Ready((_, more)) => {
                    ui.label(
                        RichText::new("Newest first. Click one for its page, to add that printing to a deck or the buy list.")
                            .weak()
                            .size(12.0),
                    );
                    ui.add_space(4.0);
                    let columns = ((ui.available_width() + super::GAP) / (TILE_WIDTH + super::GAP))
                        .floor()
                        .max(1.0) as usize;
                    let indices = page.printing_tiles.clone().unwrap_or_default();
                    for row in indices.chunks(columns) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = super::GAP;
                            for &index in row {
                                draw_tile(
                                    ui, page, &decks, index, TILE_WIDTH, &mut tiles, &mut out, vim,
                                );
                            }
                        });
                        ui.add_space(super::GAP);
                    }
                    if *more && ui.link("See every printing on Scryfall").clicked() {
                        out.open_url = Some(printings::site_url(&card));
                    }
                }
            }

            // What's played with it.
            ui.add_space(24.0);
            let kind = match &data.recs {
                Part::Ready(recs) => recs.kind,
                _ if card.can_be_commander() => edhrec::Kind::Commander,
                _ => edhrec::Kind::Card,
            };
            let source = match kind {
                edhrec::Kind::Commander => "EDHREC's commander page",
                edhrec::Kind::Card => "EDHREC",
            };
            let summary = match &data.recs {
                Part::Loading => None,
                Part::Missing => Some("no data".to_owned()),
                Part::Failed(_) => Some("couldn't load".to_owned()),
                Part::Ready(recs) => {
                    let n: usize = recs.sections.iter().map(|(_, cards)| cards.len()).sum();
                    Some(plural(n, "card"))
                }
            };
            let open = page.unfolded[Section::PlayedWith as usize];
            section_heading(
                ui,
                Section::PlayedWith,
                open,
                summary,
                source,
                &edhrec::page_url(&card.name, kind),
                &mut out,
            );
            match &data.recs {
                _ if !open => {}
                Part::Loading => loading(ui, "Asking EDHREC…"),
                Part::Missing => note(
                    ui,
                    "EDHREC has no data for this card (is it legal in Commander?)",
                ),
                Part::Failed(e) => error(ui, e),
                Part::Ready(recs) => {
                    let name = front_face(&card.name);
                    let legend = match recs.kind {
                        edhrec::Kind::Commander => format!(
                            "Under each card: the share of {name} decks that play it, and its \
                             synergy: how many percentage points more often {name} decks play \
                             it than other decks of its colours. All in {name}'s colour identity."
                        ),
                        edhrec::Kind::Card => format!(
                            "Under each card: the share of decks with {name} that play it \
                             (of those that could), and how many times likelier those decks \
                             are to play it than other decks."
                        ),
                    };
                    ui.label(RichText::new(legend).weak().size(12.0));
                    // As many columns as fit, each row on its own line.
                    let columns = ((ui.available_width() + super::GAP) / (TILE_WIDTH + super::GAP))
                        .floor()
                        .max(1.0) as usize;
                    for (title, indices) in &recs.sections {
                        if indices.is_empty() {
                            continue;
                        }
                        ui.add_space(10.0);
                        ui.label(RichText::new(title).size(16.0).strong());
                        ui.add_space(4.0);
                        for row in indices.chunks(columns) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = super::GAP;
                                for &index in row {
                                    draw_tile(
                                        ui, page, &decks, index, TILE_WIDTH, &mut tiles, &mut out,
                                        vim,
                                    );
                                }
                            });
                            ui.add_space(super::GAP);
                        }
                    }
                }
            }

            // Combos.
            ui.add_space(24.0);
            let summary = match &data.combos {
                Part::Loading => None,
                Part::Missing => Some("none known".to_owned()),
                Part::Failed(_) => Some("couldn't load".to_owned()),
                Part::Ready(list) => {
                    let more = if list.more { "+" } else { "" };
                    Some(format!("{}{more}", plural(list.combos.len(), "combo")))
                }
            };
            let open = page.unfolded[Section::Combos as usize];
            section_heading(
                ui,
                Section::Combos,
                open,
                summary,
                "Commander Spellbook",
                &combos::search_url(&card.name),
                &mut out,
            );
            match &data.combos {
                _ if !open => {}
                Part::Loading => loading(ui, "Asking Commander Spellbook…"),
                Part::Missing => note(ui, "No known combos with this card."),
                Part::Failed(e) => error(ui, e),
                Part::Ready(list) => {
                    for (combo, pieces) in &list.combos {
                        ui.add_space(8.0);
                        combo_box(ui, page, &decks, combo, pieces, &mut tiles, &mut out, vim);
                    }
                    if list.more {
                        ui.add_space(8.0);
                        if ui.link("See every combo on Commander Spellbook").clicked() {
                            out.open_url = Some(combos::search_url(&card.name));
                        }
                    }
                }
            }
            drop(data);
            ui.add_space(24.0);
            tiles
        });
        page.offset = output.state.clamped_offset().y;
        page.tiles = output.inner;
        page.scroll_to_cursor = false;
        if let Some(cursor) = page.cursor
            && cursor >= page.tiles.len()
        {
            page.cursor = page.tiles.len().checked_sub(1);
        }
        page.hovered = out.hovered;
        if vim
            && pointer_moved
            && let Some(at) = out.hovered
        {
            page.cursor = at;
        }
        if let Some(section) = out.toggle {
            page.toggle(section);
        }
        for (section, rect) in out.headings {
            self.targets.push((Target::Section(section), rect));
        }
        for (card, rect) in page.tiles.clone().into_iter().chain(out.rects) {
            self.card_rects.push((card.clone(), rect));
            self.targets.push((Target::Card(card), rect));
        }

        let ctx = ui.ctx().clone();
        if let Some(url) = out.open_url {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        if let Some(choice) = out.choice {
            self.handle(&ctx, CardAction { card: main, choice });
        }
        if let Some(action) = out.tile_action {
            self.handle(&ctx, action);
        }
        if out.back {
            self.close_card_page();
        } else if let Some(card) = out.opened {
            self.open_card_page(&ctx, card);
        }
    }
}

/// What the page asked for this frame, done once it's drawn.
#[derive(Default)]
struct PageOutput {
    back: bool,
    /// An action for the page's card.
    choice: Option<super::Choice>,
    /// A right-click menu choice on a tile.
    tile_action: Option<CardAction>,
    /// A tile clicked: open its page.
    opened: Option<CardRef>,
    open_url: Option<String>,
    /// The hovered tile (Some(None) for the card itself).
    hovered: Option<Option<usize>>,
    /// The card itself, for hint labels and the actions menu.
    rects: Vec<(CardRef, Rect)>,
    /// A section heading clicked.
    toggle: Option<Section>,
    /// The section headings, for hint labels.
    headings: Vec<(Section, Rect)>,
}

/// Name, cost, type and rules text (each face's, for double-faced cards),
/// then set, rarity, price and Commander legality.
fn details(ui: &mut egui::Ui, card: &Card, prices: &str) {
    let faces: Vec<(&str, &str, &str, &str)> = if card.card_faces.len() > 1 {
        card.card_faces
            .iter()
            .map(|f| {
                (
                    f.name.as_str(),
                    f.mana_cost.as_str(),
                    f.type_line.as_str(),
                    f.oracle_text.as_str(),
                )
            })
            .collect()
    } else {
        vec![(
            card.name.as_str(),
            card.mana_cost.as_str(),
            card.type_line.as_str(),
            card.oracle_text.as_str(),
        )]
    };
    for (i, (name, cost, type_line, text)) in faces.into_iter().enumerate() {
        if i > 0 {
            ui.add_space(10.0);
        }
        ui.horizontal_wrapped(|ui| {
            let size = if i == 0 { 28.0 } else { 22.0 };
            ui.label(RichText::new(name).size(size).color(theme::accent()));
            if i == 0 && card.game_changer {
                super::game_changer_mark(ui, 22.0);
            }
            if !cost.is_empty() {
                ui.label(RichText::new(cost).size(18.0).weak());
            }
        });
        ui.label(RichText::new(type_line).size(16.0));
        if !text.is_empty() {
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(theme::bg_dark())
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(text).size(15.0));
                });
        }
    }
    ui.add_space(8.0);
    let mut meta = vec![card.set_name.clone()];
    if !card.rarity.is_empty() {
        let mut rarity = card.rarity.clone();
        rarity[..1].make_ascii_uppercase();
        meta.push(rarity);
    }
    meta.push(prices.to_owned());
    ui.label(RichText::new(meta.join(" · ")).weak());
    let (text, colour) = match card.legalities.get("commander").map(String::as_str) {
        Some("legal") => ("Legal in Commander", theme::accent()),
        Some("banned") => ("Banned in Commander", theme::error()),
        Some("restricted") => ("Restricted in Commander", theme::error()),
        _ => ("Not legal in Commander", theme::text().gamma_multiply(0.6)),
    };
    ui.label(RichText::new(text).color(colour));
}

/// The card's actions as buttons: the same ones as its menu, plus links.
fn actions(ui: &mut egui::Ui, entries: &[Entry], card: &Card, out: &mut PageOutput) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        for entry in entries {
            match &entry.kind {
                EntryKind::Choice(super::Choice::OpenScryfall) => {}
                EntryKind::Choice(choice) => {
                    if ui.button(RichText::new(&entry.label).size(15.0)).clicked() {
                        out.choice = Some(choice.clone());
                    }
                }
                EntryKind::Submenu(items) => {
                    ui.menu_button(
                        RichText::new(format!("{} ▾", entry.label)).size(15.0),
                        |ui| {
                            for (label, choice) in items {
                                if ui.button(label).clicked() {
                                    out.choice = Some(choice.clone());
                                }
                            }
                        },
                    );
                }
                EntryKind::Note => {
                    ui.label(RichText::new(&entry.label).weak());
                }
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (label, url) in [
            ("Scryfall", crate::buylist::clean_url(&card.scryfall_uri)),
            ("EDHREC", edhrec::page_url(&card.name, edhrec_kind(card))),
            ("Commander Spellbook", combos::search_url(&card.name)),
        ] {
            if ui.link(format!("{label} ↗")).clicked() {
                out.open_url = Some(url);
            }
        }
    });
}

/// Which EDHREC page a card's link goes to.
fn edhrec_kind(card: &Card) -> edhrec::Kind {
    if card.can_be_commander() {
        edhrec::Kind::Commander
    } else {
        edhrec::Kind::Card
    }
}

fn plural(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

/// A section's heading: click it (or its hint) to fold or unfold the section.
/// Folded, it says how much is inside (or spins while that's loading).
fn section_heading(
    ui: &mut egui::Ui,
    section: Section,
    open: bool,
    summary: Option<String>,
    source: &str,
    url: &str,
    out: &mut PageOutput,
) {
    let title = match section {
        Section::PlayedWith => "Played with",
        Section::Combos => "Combos",
        Section::Printings => "Printings",
    };
    ui.horizontal(|ui| {
        let arrow = if open { "▾" } else { "▸" };
        let heading = ui
            .add(
                egui::Button::new(
                    RichText::new(format!("{arrow} {title}"))
                        .size(22.0)
                        .color(theme::accent()),
                )
                .frame(false),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if open { "Fold away" } else { "Show" });
        if heading.clicked() {
            out.toggle = Some(section);
        }
        out.headings.push((section, heading.rect));
        if !open {
            match summary {
                Some(summary) => {
                    ui.label(RichText::new(summary).weak());
                }
                None => {
                    ui.spinner();
                }
            }
        }
        ui.add_space(8.0);
        if ui
            .link(RichText::new(format!("from {source} ↗")).weak())
            .clicked()
        {
            out.open_url = Some(url.to_owned());
        }
    });
    ui.separator();
}

fn loading(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(RichText::new(text).weak());
    });
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).weak());
}

fn error(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(theme::error()));
}

/// One tile, recorded in `tiles` (draw order is the cursor's order).
#[allow(clippy::too_many_arguments)]
fn draw_tile(
    ui: &mut egui::Ui,
    page: &CardPage,
    decks: &Option<Vec<crate::archidekt::DeckSummary>>,
    index: usize,
    width: f32,
    tiles: &mut Vec<(CardRef, Rect)>,
    out: &mut PageOutput,
    vim: bool,
) {
    let card_ref = CardRef {
        list: page.cards.clone(),
        index,
    };
    let position = tiles.len();
    let highlighted = if vim {
        page.cursor == Some(position)
    } else {
        page.hovered == Some(Some(position))
    };
    let menu = TileMenu {
        card: card_ref.clone(),
        decks: decks.as_deref(),
        current_deck: None,
        commanders: 0,
        in_buy_list: false,
    };
    let mut cards = page.cards.lock().unwrap();
    let Some(card) = cards.cards.get_mut(index) else {
        return;
    };
    let tile = card_tile(
        ui,
        card,
        &menu,
        highlighted,
        Vec2::new(width, width * super::CARD_ASPECT),
        &[],
    );
    drop(cards);
    if highlighted && vim && page.scroll_to_cursor {
        ui.scroll_to_rect(tile.rect, None);
    }
    if tile.hovered {
        out.hovered = Some(Some(position));
    }
    if tile.clicked {
        out.opened = Some(card_ref.clone());
    }
    if tile.action.is_some() {
        out.tile_action = tile.action;
    }
    tiles.push((card_ref, tile.rect));
}

/// One combo: its other cards, then what it does and how.
#[allow(clippy::too_many_arguments)]
fn combo_box(
    ui: &mut egui::Ui,
    page: &CardPage,
    decks: &Option<Vec<crate::archidekt::DeckSummary>>,
    combo: &Combo,
    pieces: &[Result<usize, String>],
    tiles: &mut Vec<(CardRef, Rect)>,
    out: &mut PageOutput,
    vim: bool,
) {
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(10.0)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = super::GAP;
                for piece in pieces {
                    match piece {
                        Ok(index) => {
                            draw_tile(ui, page, decks, *index, COMBO_TILE_WIDTH, tiles, out, vim)
                        }
                        Err(name) => {
                            let size =
                                Vec2::new(COMBO_TILE_WIDTH, COMBO_TILE_WIDTH * super::CARD_ASPECT);
                            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                            ui.painter().rect_filled(rect, 10.0, theme::bg_dark());
                            ui.put(
                                rect.shrink(8.0),
                                egui::Label::new(RichText::new(name).weak()).wrap(),
                            );
                        }
                    }
                }
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    for feature in &combo.produces {
                        ui.label(RichText::new(format!("• {feature}")).color(theme::accent()));
                    }
                    if !combo.requires.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!(
                            "Also needs: {}",
                            combo.requires.join(", ")
                        )));
                    }
                    if !combo.mana.is_empty() {
                        ui.label(RichText::new(format!("Mana each time: {}", combo.mana)));
                    }
                    if !combo.prerequisites.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&combo.prerequisites).weak().size(13.0));
                    }
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new("How it works")
                        .id_salt(("combo", &combo.id))
                        .show(ui, |ui| {
                            for (i, step) in combo.steps.lines().enumerate() {
                                ui.label(RichText::new(format!("{}. {step}", i + 1)).size(13.0));
                            }
                        });
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if combo.popularity > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "in {} decks",
                                    edhrec::thousands(combo.popularity)
                                ))
                                .weak(),
                            );
                        }
                        if ui.link("Commander Spellbook ↗").clicked() {
                            out.open_url = Some(combo.url());
                        }
                    });
                });
            });
        });
}
