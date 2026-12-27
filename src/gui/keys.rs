//! Vim mode: routing keys to the `:` command line, hint labels, a card's
//! keyboard menu or the vim editor (`crate::vim`), and drawing those plus the
//! status line.

use super::{App, CardAction, CardRef, DeckList, Entry, EntryKind, Target, View, theme};
use crate::vim::{CardMove, Effect, Key, Mode};
use eframe::egui::{self, Event, FontId, Id, LayerId, Order, Rect, RichText, Vec2};
use std::sync::Arc;

/// Hint label characters: the home row first, and never `q`.
const HINT_CHARS: &[char] = &[
    'a', 's', 'd', 'f', 'j', 'k', 'l', 'g', 'h', 'w', 'e', 'r', 'u', 'i', 'o',
];

pub(super) struct Hints {
    labels: Vec<(String, Target, Rect)>,
    typed: String,
}

/// A card's menu opened from the keyboard.
pub(super) struct KeyMenu {
    card: CardRef,
    selected: usize,
    /// The highlighted line of an open submenu.
    sub: Option<usize>,
}

/// `n` labels of equal length from `HINT_CHARS`.
fn hint_labels(n: usize) -> Vec<String> {
    let k = HINT_CHARS.len();
    let mut len = 1;
    while k.pow(len) < n {
        len += 1;
    }
    (0..n)
        .map(|i| {
            (0..len)
                .rev()
                .map(|d| HINT_CHARS[(i / k.pow(d)) % k])
                .collect()
        })
        .collect()
}

/// The keys pressed this frame, as vim sees them.
fn pressed_keys(ctx: &egui::Context) -> Vec<Key> {
    ctx.input(|input| {
        let mut keys = Vec::new();
        for event in &input.events {
            match event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => match key {
                    egui::Key::Escape => keys.push(Key::Esc),
                    egui::Key::Enter => keys.push(Key::Enter),
                    egui::Key::Backspace => keys.push(Key::Backspace),
                    egui::Key::OpenBracket if modifiers.ctrl => keys.push(Key::Esc),
                    egui::Key::H if modifiers.ctrl => keys.push(Key::Ctrl('h')),
                    egui::Key::J if modifiers.ctrl => keys.push(Key::Ctrl('j')),
                    egui::Key::K if modifiers.ctrl => keys.push(Key::Ctrl('k')),
                    egui::Key::L if modifiers.ctrl => keys.push(Key::Ctrl('l')),
                    egui::Key::R if modifiers.ctrl => keys.push(Key::Ctrl('r')),
                    egui::Key::A if modifiers.ctrl => keys.push(Key::Ctrl('a')),
                    egui::Key::X if modifiers.ctrl => keys.push(Key::Ctrl('x')),
                    _ => {}
                },
                Event::Text(text) => keys.extend(text.chars().map(Key::Char)),
                _ => {}
            }
        }
        keys
    })
}

impl App {
    pub(super) fn vim_input(&mut self, ctx: &egui::Context) {
        // Dialogs with text boxes get the keys.
        if self.settings_open || self.new_deck.is_some() || self.shop.is_some() || self.welcome {
            return;
        }
        let keys = pressed_keys(ctx);
        if self.vim.mode == Mode::Insert {
            // The text box handles typing (and Enter); Esc leaves insert mode.
            if keys.contains(&Key::Esc) {
                self.vim.leave_insert(&self.query, self.insert_cursor);
                ctx.memory_mut(|m| m.surrender_focus(self.search_id));
            }
            return;
        }
        for key in keys {
            if self.vim.mode == Mode::Insert {
                break; // the rest of this frame's typing goes to the box
            }
            self.route(ctx, key);
        }
        // Nothing else should act on keys outside insert mode.
        if self.vim.mode != Mode::Insert {
            ctx.input_mut(|i| {
                i.events
                    .retain(|e| !matches!(e, Event::Text(_) | Event::Key { .. }))
            });
        }
    }

    fn route(&mut self, ctx: &egui::Context, key: Key) {
        if self.help_open {
            // The cheat sheet takes every key; Esc, ? or q close it.
            if matches!(key, Key::Esc | Key::Enter | Key::Char('?' | 'q')) {
                self.help_open = false;
            }
            return;
        }
        if let Some(command) = &mut self.command {
            match key {
                Key::Char(c) => command.push(c),
                Key::Ctrl(_) => {}
                Key::Backspace => {
                    if command.pop().is_none() {
                        self.command = None;
                    }
                }
                Key::Esc => self.command = None,
                Key::Enter => {
                    let command = self.command.take().unwrap_or_default();
                    self.run_command(ctx, &command);
                }
            }
            return;
        }
        if self.hints.is_some() {
            return self.hint_key(ctx, key);
        }
        if self.key_menu.is_some() {
            return self.menu_key(ctx, key);
        }
        self.message = None;
        if key == Key::Esc && self.view == View::Card && self.vim.mode == Mode::Normal {
            return self.close_card_page();
        }
        // On a card page, P shows every printing (there's no text to paste).
        if key == Key::Char('P')
            && self.view == View::Card
            && self.vim.mode == Mode::Normal
            && self.vim.pending_keys().is_empty()
        {
            if let Some(page) = self.pages.last_mut() {
                page.show_printings();
            }
            return;
        }
        let effect = self.vim.key(&mut self.query, key);
        self.apply_effect(ctx, effect);
    }

    fn apply_effect(&mut self, ctx: &egui::Context, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Insert => self.place_insert_cursor = true,
            Effect::Card(movement) => match self.pages.last_mut() {
                Some(page) if self.view == View::Card => page.move_cursor(movement),
                _ => self.move_cursor(movement),
            },
            Effect::Step(forward) => match self.view {
                View::Card => self.step_card_page(ctx, forward),
                _ => self.step_cursor(forward),
            },
            Effect::Line(movement) => match self.view {
                View::Decks => self.move_cursor(movement),
                View::Card => {
                    if let Some(page) = self.pages.last_mut() {
                        page.scroll(match movement {
                            CardMove::Down(n) => n as f32,
                            CardMove::Up(n) => -(n as f32),
                            _ => 0.0,
                        });
                    }
                }
                _ => {}
            },
            Effect::Hints => self.start_hints(),
            Effect::Settings => {
                self.settings_open = true;
                self.form_username = self.settings.archidekt_username.clone();
                self.form_password.clear();
            }
            Effect::Command => self.command = Some(String::new()),
            Effect::Decks => self.show_decks(ctx),
            Effect::BuyList => self.open_buy_list(ctx),
            Effect::Help => self.help_open = true,
            Effect::Section(forward) => {
                if matches!(self.view, View::Deck { .. }) {
                    self.cycle_deck_filter(forward);
                }
            }
            Effect::QuickAdd => self.quick_edit(ctx, true),
            Effect::QuickRemove => self.quick_edit(ctx, false),
            Effect::Manaleak => self.open_shop(ctx, Some(crate::shops::Store::Manaleak)),
            Effect::Madhouse => self.open_shop(ctx, Some(crate::shops::Store::MagicMadhouse)),
            Effect::Cheapest => self.open_shop(ctx, None),
            Effect::Enter => match self.view {
                View::Decks => self.open_highlighted_deck(ctx),
                // On a card page, the card itself opens its actions menu.
                _ => {
                    if let Some(card) = self.highlighted_card() {
                        self.open_card_page(ctx, card);
                    }
                }
            },
            Effect::Backspace => match self.view {
                View::Card => self.close_card_page(),
                View::Deck { .. } => self.view = View::Decks,
                View::Decks | View::BuyList => {
                    if self.query.trim().is_empty() {
                        if self.view == View::BuyList {
                            // Those were the buy list's cards, not search results.
                            self.reset_results();
                            self.results.lock().unwrap().status = super::Status::Idle;
                        }
                        self.view = View::Search;
                    } else {
                        self.start_search(ctx, super::Trigger::Enter);
                    }
                }
                View::Search => {}
            },
        }
    }

    fn move_cursor(&mut self, movement: CardMove) {
        let (cursor, len, columns) = match self.view {
            View::Decks => {
                let len = match &*self.decks.lock().unwrap() {
                    DeckList::Loaded(list) => list.len(),
                    _ => 0,
                };
                (&mut self.deck_cursor, len, 1)
            }
            _ => {
                let len = self.shown().len();
                (&mut self.card_cursor, len, self.columns.max(1))
            }
        };
        if len == 0 {
            return;
        }
        *cursor = match movement {
            CardMove::Left(n) if columns > 1 => cursor.saturating_sub(n),
            CardMove::Right(n) if columns > 1 => *cursor + n,
            CardMove::Left(_) | CardMove::Right(_) => *cursor,
            CardMove::Up(n) => cursor.saturating_sub(n * columns),
            CardMove::Down(n) => *cursor + n * columns,
            CardMove::First => 0,
            CardMove::Last => len - 1,
        }
        .min(len - 1);
        self.scroll_to_cursor = true;
    }

    /// `n` / `p` in a list: the next or previous card (or deck), across rows.
    fn step_cursor(&mut self, forward: bool) {
        let (cursor, len) = match self.view {
            View::Decks => {
                let len = match &*self.decks.lock().unwrap() {
                    DeckList::Loaded(list) => list.len(),
                    _ => 0,
                };
                (&mut self.deck_cursor, len)
            }
            _ => {
                let len = self.shown().len();
                (&mut self.card_cursor, len)
            }
        };
        if len == 0 {
            return;
        }
        *cursor = if forward {
            (*cursor + 1).min(len - 1)
        } else {
            cursor.saturating_sub(1)
        };
        self.scroll_to_cursor = true;
    }

    fn open_highlighted_deck(&mut self, ctx: &egui::Context) {
        let deck = match &*self.decks.lock().unwrap() {
            DeckList::Loaded(list) => list.get(self.deck_cursor).cloned(),
            _ => None,
        };
        if let Some(deck) = deck {
            self.open_deck(ctx, &deck);
        }
    }

    fn run_command(&mut self, ctx: &egui::Context, command: &str) {
        match command.trim() {
            "" => {}
            "q" | "q!" | "qa" | "qa!" | "quit" | "wq" | "x" => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            other => self.message = Some(format!("Not an editor command: {other}")),
        }
    }

    fn start_hints(&mut self) {
        if self.targets.is_empty() {
            self.message = Some("Nothing to pick".into());
            return;
        }
        let labels = hint_labels(self.targets.len());
        self.hints = Some(Hints {
            labels: labels
                .into_iter()
                .zip(self.targets.iter().cloned())
                .map(|(label, (target, rect))| (label, target, rect))
                .collect(),
            typed: String::new(),
        });
    }

    fn hint_key(&mut self, ctx: &egui::Context, key: Key) {
        let Some(hints) = &mut self.hints else {
            return;
        };
        match key {
            Key::Esc => self.hints = None,
            Key::Backspace => {
                hints.typed.pop();
            }
            Key::Char(c) => {
                hints.typed.push(c.to_ascii_lowercase());
                let typed = hints.typed.clone();
                let mut matching = hints.labels.iter().filter(|(l, ..)| l.starts_with(&typed));
                match matching.next() {
                    None => self.hints = None,
                    Some((label, target, _)) if *label == typed => {
                        let target = target.clone();
                        self.hints = None;
                        self.pick(ctx, target);
                    }
                    Some(_) => {}
                }
            }
            Key::Enter | Key::Ctrl(_) => {}
        }
    }

    fn pick(&mut self, ctx: &egui::Context, target: Target) {
        match target {
            Target::Card(card) => {
                if Arc::ptr_eq(&card.list, &self.results)
                    && let Some(position) = self.shown().iter().position(|&i| i == card.index)
                {
                    self.card_cursor = position;
                }
                self.open_card_page(ctx, card);
            }
            Target::Deck(deck) => self.open_deck(ctx, &deck),
            Target::Filter(filter) => self.set_deck_filter(filter),
            Target::NewDeck => self.open_new_deck(ctx),
            Target::Shop(store) => self.open_shop(ctx, store),
            Target::Section(section) => {
                if let Some(page) = self.pages.last_mut() {
                    page.toggle(section);
                }
            }
        }
    }

    pub(super) fn open_key_menu(&mut self, card: CardRef) {
        let Some(entries) = self.entries_for(&card) else {
            return;
        };
        let first = entries
            .iter()
            .position(|e| !matches!(e.kind, EntryKind::Note))
            .unwrap_or(0);
        self.key_menu = Some(KeyMenu {
            card,
            selected: first,
            sub: None,
        });
    }

    fn menu_key(&mut self, ctx: &egui::Context, key: Key) {
        let Some(menu) = &mut self.key_menu else {
            return;
        };
        let card = menu.card.clone();
        let Some(entries) = self.entries_for(&card) else {
            self.key_menu = None;
            return;
        };
        let Some(menu) = &mut self.key_menu else {
            return;
        };
        let selectable: Vec<usize> = (0..entries.len())
            .filter(|&i| !matches!(entries[i].kind, EntryKind::Note))
            .collect();
        let step = |current: usize, forward: bool| {
            let at = selectable.iter().position(|&i| i == current).unwrap_or(0);
            let next = if forward {
                (at + 1).min(selectable.len().saturating_sub(1))
            } else {
                at.saturating_sub(1)
            };
            selectable.get(next).copied().unwrap_or(current)
        };
        // Ctrl-hjkl work like hjkl in the menu.
        let key = match key {
            Key::Ctrl(c @ ('h' | 'j' | 'k' | 'l')) => Key::Char(c),
            key => key,
        };
        let choose = matches!(key, Key::Enter | Key::Char('l' | ' '));
        let back = matches!(key, Key::Esc | Key::Char('h'));
        match (menu.sub, key) {
            (None, Key::Char('j')) => menu.selected = step(menu.selected, true),
            (None, Key::Char('k')) => menu.selected = step(menu.selected, false),
            (None, _) if back => self.key_menu = None,
            (None, _) if choose => match entries.get(menu.selected).map(|e| &e.kind) {
                Some(EntryKind::Choice(choice)) => {
                    let choice = choice.clone();
                    self.key_menu = None;
                    self.handle(
                        ctx,
                        CardAction {
                            card: card.clone(),
                            choice,
                        },
                    );
                }
                Some(EntryKind::Submenu(_)) => menu.sub = Some(0),
                _ => {}
            },
            (Some(sub), key) => {
                let Some(EntryKind::Submenu(items)) = entries.get(menu.selected).map(|e| &e.kind)
                else {
                    menu.sub = None;
                    return;
                };
                match key {
                    Key::Char('j') => menu.sub = Some((sub + 1).min(items.len() - 1)),
                    Key::Char('k') => menu.sub = Some(sub.saturating_sub(1)),
                    _ if back => menu.sub = None,
                    _ if choose => {
                        if let Some((_, choice)) = items.get(sub) {
                            let choice = choice.clone();
                            self.key_menu = None;
                            self.handle(
                                ctx,
                                CardAction {
                                    card: card.clone(),
                                    choice,
                                },
                            );
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub(super) fn draw_hints(&mut self, ctx: &egui::Context) {
        let Some(hints) = &self.hints else {
            return;
        };
        let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("hints")));
        let font = FontId::proportional(20.0);
        for (label, _, rect) in &hints.labels {
            if !label.starts_with(&hints.typed) {
                continue;
            }
            let galley = painter.layout_no_wrap(label.to_uppercase(), font.clone(), theme::bg());
            // Inside cards; on small targets like buttons, over their corner.
            let pos = if rect.height() < 60.0 {
                rect.left_top() - Vec2::new(4.0, 6.0)
            } else {
                rect.left_top() + Vec2::new(10.0, 10.0)
            };
            let tag = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(7.0, 3.0));
            painter.rect_filled(tag, 4.0, theme::accent());
            painter.rect_stroke(
                tag,
                4.0,
                egui::Stroke::new(1.5, theme::bg_dark()),
                egui::StrokeKind::Outside,
            );
            painter.galley(pos, galley, theme::bg());
            // Dim what's already been typed.
            if !hints.typed.is_empty() {
                let typed = painter.layout_no_wrap(
                    hints.typed.to_uppercase(),
                    font.clone(),
                    theme::bg().gamma_multiply(0.35),
                );
                painter.rect_filled(Rect::from_min_size(pos, typed.size()), 0.0, theme::accent());
                painter.galley(pos, typed, theme::bg());
            }
        }
    }

    pub(super) fn draw_key_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = &self.key_menu else {
            return;
        };
        let (card, selected, sub) = (menu.card.clone(), menu.selected, menu.sub);
        let Some(entries) = self.entries_for(&card) else {
            self.key_menu = None;
            return;
        };
        let screen = ctx.content_rect();
        let anchor = self
            .card_rects
            .iter()
            .find(|(c, _)| c.is(&card))
            .map(|(_, rect)| *rect)
            .unwrap_or(Rect::from_center_size(screen.center(), Vec2::ZERO));
        // Beside the card, on whichever side has room.
        let pos = if anchor.right() + 260.0 < screen.right() {
            anchor.right_top() + Vec2::new(10.0, 0.0)
        } else {
            anchor.left_top() - Vec2::new(270.0, 0.0)
        };
        let mut clicked: Option<CardAction> = None;
        let mut sub_anchor = None;
        let style = ctx.global_style();
        let area = egui::Area::new(Id::unique("key-menu"))
            .order(Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::menu(&style).show(ui, |ui| {
                    ui.set_min_width(240.0);
                    for (i, entry) in entries.iter().enumerate() {
                        menu_line(
                            ui,
                            entry,
                            i == selected,
                            &mut sub_anchor,
                            &mut clicked,
                            &card,
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("j/k move · l/Enter pick · h/Esc back")
                            .weak()
                            .size(11.0),
                    );
                });
            });
        if let (Some(sub), Some(EntryKind::Submenu(items))) =
            (sub, entries.get(selected).map(|e| &e.kind))
        {
            let y = sub_anchor.map_or(area.response.rect.top(), |r: Rect| r.top());
            egui::Area::new(Id::unique("key-submenu"))
                .order(Order::Foreground)
                .fixed_pos(egui::pos2(area.response.rect.right() + 4.0, y))
                .show(ctx, |ui| {
                    egui::Frame::menu(&style).show(ui, |ui| {
                        ui.set_min_width(220.0);
                        for (i, (label, choice)) in items.iter().enumerate() {
                            if ui.add(egui::Button::selectable(i == sub, label)).clicked() {
                                clicked = Some(CardAction {
                                    card: card.clone(),
                                    choice: choice.clone(),
                                });
                            }
                        }
                    });
                });
        }
        if let Some(action) = clicked {
            self.key_menu = None;
            self.handle(ctx, action);
        }
    }

    pub(super) fn status_line(&self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let mode = if self.command.is_some() {
                "COMMAND"
            } else if self.hints.is_some() {
                "HINT"
            } else if self.key_menu.is_some() {
                "MENU"
            } else {
                match self.vim.mode {
                    Mode::Normal => "NORMAL",
                    Mode::Insert => "INSERT",
                    Mode::Visual => "VISUAL",
                }
            };
            egui::Frame::new()
                .fill(theme::accent())
                .corner_radius(4.0)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(mode).color(theme::bg()).strong());
                });
            ui.add_space(8.0);
            if let Some(command) = &self.command {
                ui.label(RichText::new(format!(":{command}█")).size(15.0));
            } else if let Some(message) = &self.message {
                ui.label(RichText::new(message).color(theme::error()));
            } else if self.searching_deck() {
                if let Some(reason) = self.deck_matches.lock().unwrap().error_for(&self.query) {
                    ui.label(RichText::new(reason).color(theme::error()));
                }
            } else if let Some(note) = &self.results.lock().unwrap().note
                && note.query == self.full_query()
            {
                let text = RichText::new(&note.text);
                ui.label(if note.invalid {
                    text.color(theme::error())
                } else {
                    text.weak()
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let pending = match &self.hints {
                    Some(hints) => hints.typed.to_uppercase(),
                    None => self.vim.pending_keys(),
                };
                ui.label(RichText::new(pending).weak());
            });
        });
        ui.add_space(2.0);
    }
}

/// One line of the keyboard menu; clicking works too.
fn menu_line(
    ui: &mut egui::Ui,
    entry: &Entry,
    selected: bool,
    sub_anchor: &mut Option<Rect>,
    clicked: &mut Option<CardAction>,
    card: &CardRef,
) {
    match &entry.kind {
        EntryKind::Note => {
            ui.label(RichText::new(&entry.label).weak());
        }
        EntryKind::Choice(choice) => {
            if ui
                .add(egui::Button::selectable(selected, entry.label.as_str()))
                .clicked()
            {
                *clicked = Some(CardAction {
                    card: card.clone(),
                    choice: choice.clone(),
                });
            }
        }
        EntryKind::Submenu(_) => {
            let response = ui.add(egui::Button::selectable(
                selected,
                format!("{} ▸", entry.label),
            ));
            if selected {
                *sub_anchor = Some(response.rect);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_labels_are_unique_and_skip_q() {
        let labels = hint_labels(40);
        assert_eq!(labels.len(), 40);
        assert!(labels.iter().all(|l| l.len() == 2 && !l.contains('q')));
        let mut sorted = labels.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 40);
        assert_eq!(hint_labels(5), ["a", "s", "d", "f", "j"]);
    }
}
