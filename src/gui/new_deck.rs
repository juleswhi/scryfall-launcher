//! Making a new Archidekt deck: the "New deck" button on the deck list opens
//! a dialog for its name, format and privacy; once Archidekt has made it, it
//! opens (empty, ready for cards) and becomes the quick deck.

use super::{App, theme};
use crate::archidekt::{DeckSummary, FORMATS};
use eframe::egui::{self, Align, Layout, RichText, Vec2};
use std::sync::{Arc, Mutex};

pub(super) struct NewDeckForm {
    name: String,
    /// Index into `FORMATS`.
    format: usize,
    private: bool,
    /// Set while Archidekt is making the deck, then to how that went.
    state: Arc<Mutex<Creating>>,
    focus: bool,
}

#[derive(Default)]
enum Creating {
    #[default]
    Idle,
    Busy,
    Done(u64, String),
    Failed(String),
}

impl App {
    pub(super) fn open_new_deck(&mut self, ctx: &egui::Context) {
        if self.current_account().is_none() {
            self.toasts
                .error(ctx, "Log in to Archidekt from Settings to make decks");
            return;
        }
        self.new_deck = Some(NewDeckForm {
            name: String::new(),
            format: 0,
            private: false,
            state: Arc::default(),
            focus: true,
        });
    }

    /// The "Your decks" line above the deck list, with the New deck button.
    pub(super) fn deck_list_header(&mut self, ui: &mut egui::Ui) {
        let logged_in = self.current_account().is_some();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Your decks")
                    .size(22.0)
                    .color(theme::accent()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = ui.add_enabled(
                    logged_in,
                    egui::Button::new(RichText::new("+  New deck").size(16.0)),
                );
                let button = if logged_in {
                    button
                } else {
                    button.on_disabled_hover_text("Log in to Archidekt from Settings to make decks")
                };
                if button.clicked() {
                    self.open_new_deck(ui.ctx());
                }
                if logged_in {
                    self.targets.push((super::Target::NewDeck, button.rect));
                }
            });
        });
        ui.add_space(8.0);
    }

    pub(super) fn new_deck_window(&mut self, ctx: &egui::Context) {
        let account = self.current_account();
        let Some(form) = &mut self.new_deck else {
            return;
        };
        // How the last attempt went.
        let mut created = None;
        let mut failed = None;
        {
            let mut state = form.state.lock().unwrap();
            match std::mem::take(&mut *state) {
                Creating::Done(id, name) => created = Some((id, name)),
                Creating::Failed(e) => {
                    failed = Some(e.clone());
                    *state = Creating::Failed(e);
                }
                other => *state = other,
            }
        }
        if let Some((id, name)) = created {
            self.new_deck = None;
            self.toasts.show(ctx, format!("Made {name}"));
            self.refresh_decks(ctx);
            self.open_deck(ctx, &DeckSummary::new(id, &name));
            return;
        }
        let busy = matches!(*form.state.lock().unwrap(), Creating::Busy);
        let mut create = false;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("new-deck"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(RichText::new("New deck").size(22.0).color(theme::accent()));
                ui.add_space(12.0);
                egui::Grid::new("new-deck-grid")
                    .num_columns(2)
                    .spacing([12.0, 10.0])
                    .show(ui, |ui| {
                        ui.label("Name");
                        let name = ui.add(
                            egui::TextEdit::singleline(&mut form.name)
                                .hint_text("e.g. Kykar Spellslinger")
                                .desired_width(300.0)
                                .margin(Vec2::new(8.0, 6.0)),
                        );
                        if std::mem::take(&mut form.focus) {
                            name.request_focus();
                        }
                        if name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            create = true;
                        }
                        ui.end_row();
                        ui.label("Format");
                        egui::ComboBox::from_id_salt("new-deck-format")
                            .selected_text(FORMATS[form.format].0)
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for (i, (label, _)) in FORMATS.iter().enumerate() {
                                    ui.selectable_value(&mut form.format, i, *label);
                                }
                            });
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut form.private, "Private (only you can see it)");
                        ui.end_row();
                    });
                if let Some(e) = &failed {
                    ui.add_space(8.0);
                    ui.label(RichText::new(e).color(theme::error()));
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let ready = !form.name.trim().is_empty() && !busy;
                    if ui.add_enabled(ready, egui::Button::new("Create")).clicked() {
                        create = true;
                    }
                    if busy {
                        ui.spinner();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if modal.should_close() {
            self.new_deck = None;
            self.focus_search = true;
            return;
        }
        let name = form.name.trim().to_owned();
        if create && !busy && !name.is_empty() {
            let Some(account) = account else {
                return;
            };
            let (format, private) = (FORMATS[form.format].1, form.private);
            let state = form.state.clone();
            *state.lock().unwrap() = Creating::Busy;
            let ctx = ctx.clone();
            self.runtime.spawn(async move {
                let outcome = account.create_deck(&name, format, private).await;
                *state.lock().unwrap() = match outcome {
                    Ok(id) => Creating::Done(id, name),
                    Err(e) => Creating::Failed(format!("couldn't make the deck: {e}")),
                };
                ctx.request_repaint();
            });
        }
    }
}
