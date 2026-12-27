//! The keyboard cheat sheet, opened with `?` (vim mode) or F1.

use super::{App, theme};
use eframe::egui::{self, RichText};

/// Sections of the cheat sheet: a title and its (keys, what they do) rows.
const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Modes",
        &[
            ("i a I A", "type in the search bar"),
            ("Esc  Ctrl-c  Ctrl-[", "back to normal mode, close menus"),
            ("Enter (typing)", "normal mode on the first card"),
            ("v", "visual mode (select text)"),
            (":q", "quit"),
        ],
    ),
    (
        "Cards",
        &[
            ("Ctrl-h j k l", "move between cards"),
            ("n  p", "next / previous card, across rows"),
            ("gg  G", "first / last card"),
            ("Enter", "open the card's page"),
            ("P (card page)", "every printing of the card"),
            ("ga  gr  Ctrl-a  Ctrl-x", "quick add / remove one copy"),
            ("q", "hint labels: type one to open that card"),
            ("j k  l Enter  h Esc", "in a menu: move, pick, back"),
        ],
    ),
    (
        "Views",
        &[
            (
                "gd",
                "your Archidekt decks (j k move, Enter opens; q then the New deck label to make one)",
            ),
            ("[ ]", "in a deck: previous / next section filter"),
            (
                "Tab",
                "type in the search bar; in a deck, also switch between searching it and Scryfall",
            ),
            ("gb", "your buy list"),
            ("Ctrl-6", "back to the previous view, and again to return"),
            (
                "gm  gM",
                "the buy list (or the deck in view) on Manaleak / Magic Madhouse, into your cart",
            ),
            (
                "gc",
                "the cheapest copies from either shop, into their carts (buy list or deck)",
            ),
            ("gs", "Settings"),
            ("Backspace", "back to the search results"),
            ("?  F1", "this cheat sheet"),
        ],
    ),
    (
        "Quick add / remove",
        &[
            ("in a deck", "ga one more copy, gr one fewer"),
            ("in the buy list", "gr takes the card off it"),
            ("anywhere else", "to / from the deck you last opened"),
        ],
    ),
    (
        "Card page",
        &[
            ("Enter", "on the card: its actions menu"),
            ("q", "then a heading's label: unfold Played with / Combos"),
            (
                "n  p",
                "the next / previous card's page, in the list it came from",
            ),
            ("Ctrl-h j k l", "move through the cards below"),
            ("Enter", "on a card below: open its page"),
            ("j k  gg G", "scroll / top / last card"),
            ("Esc  Backspace", "back"),
        ],
    ),
    (
        "Search text",
        &[
            ("h l  w b e  W B E", "move by character / word"),
            ("0 ^ $", "start / first word / end"),
            ("f F t T  ; ,", "jump to a character, repeat"),
            ("d c y + motion", "delete / change / copy"),
            ("dd cc yy  D C", "whole line / to the end"),
            ("x X s r", "delete, substitute, replace a character"),
            ("P  u  Ctrl-r", "paste, undo, redo"),
        ],
    ),
];

impl App {
    pub(super) fn help_window(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::popup(&ctx.global_style())
            .fill(theme::bg_raised())
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .inner_margin(24);
        let modal = egui::Modal::new(egui::Id::unique("help"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Keyboard").size(22.0).color(theme::accent()));
                    if !self.settings.vim_mode {
                        ui.label(
                            RichText::new("(turn on Vim mode in Settings to use these)").weak(),
                        );
                    }
                });
                ui.add_space(12.0);
                egui::Grid::new("help-columns")
                    .num_columns(2)
                    .spacing([36.0, 20.0])
                    .show(ui, |ui| {
                        for (i, (title, rows)) in SECTIONS.iter().enumerate() {
                            ui.vertical(|ui| section(ui, title, rows));
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                ui.add_space(8.0);
                ui.label(RichText::new("Esc, ? or q to close").weak());
            });
        if modal.should_close() {
            self.help_open = false;
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str, rows: &[(&str, &str)]) {
    ui.label(
        RichText::new(title)
            .size(16.0)
            .strong()
            .color(theme::text()),
    );
    ui.add_space(4.0);
    egui::Grid::new(("help", title))
        .num_columns(2)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            for (keys, what) in rows {
                ui.label(RichText::new(*keys).color(theme::accent()));
                ui.label(RichText::new(*what).color(theme::text()));
                ui.end_row();
            }
        });
}
