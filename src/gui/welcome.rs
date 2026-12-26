//! The first-run welcome: shown instead of the usual window when there are
//! no saved settings yet, it walks through the Settings that matter (the
//! Archidekt account, Manaleak, the search prompt, theme and Vim mode) and
//! saves them, so it isn't shown again.

use super::{App, Login, View, theme};
use eframe::egui::{self, Align, Layout, RichText, Vec2};

/// The welcome's column, at most this wide.
const WIDTH: f32 = 600.0;

impl App {
    pub(super) fn welcome(&mut self, ui: &mut egui::Ui) {
        // Enter finishes, unless it's for a text box (checked before they're
        // drawn, as Enter also takes the focus off a text box).
        let mut finish =
            ui.input(|i| i.key_pressed(egui::Key::Enter)) && ui.memory(|m| m.focused().is_none());
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let width = WIDTH.min(ui.available_width() - 16.0);
                let margin = ((ui.available_width() - width) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(margin);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.add_space(28.0);
                        ui.label(
                            RichText::new("Welcome to Scryfall Launcher")
                                .size(30.0)
                                .color(theme::accent()),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Search Magic cards as you type, see what's played with them \
                                 and their combos, edit your Archidekt decks and keep a buy list. \
                                 A few things to set up first; all of them are optional, and you \
                                 can change them any time in Settings (the gear button).",
                            )
                            .weak(),
                        );
                        ui.add_space(18.0);

                        step(ui, 1, "Your decks", "Connect Archidekt to browse and edit your decks here. A password is kept in your desktop keyring, never in a file.", |ui| {
                            self.archidekt_settings(ui)
                        });
                        step(ui, 2, "Shops", "The buy list shows which shops have your cards in stock. Magic Madhouse needs no login.", |ui| {
                            self.manaleak_settings(ui)
                        });
                        step(ui, 3, "Searching", "Results update as you type.", |ui| {
                            self.search_settings(ui)
                        });
                        step(ui, 4, "Look and keys", "Pick a theme, and turn on Vim mode to drive everything from the keyboard (press ? for every key).", |ui| {
                            self.appearance_settings(ui);
                            ui.add_space(12.0);
                            self.keyboard_settings(ui);
                        });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let start = egui::Button::new(
                                RichText::new("Get started")
                                    .size(18.0)
                                    .color(theme::bg_dark()),
                            )
                            .fill(theme::accent())
                            .min_size(Vec2::new(160.0, 40.0));
                            if ui.add(start).clicked() {
                                finish = true;
                            }
                            ui.label(RichText::new("or press Enter").weak());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.link("Skip for now").clicked() {
                                    finish = true;
                                }
                            });
                        });
                        ui.add_space(28.0);
                    });
                });
            });
        if finish {
            self.finish_welcome(ui.ctx());
        }
    }

    /// Save what was set up (including details typed but not yet saved with
    /// their own buttons) and open the usual window.
    pub(super) fn finish_welcome(&mut self, ctx: &egui::Context) {
        self.welcome = false;
        let username = self.form_username.trim().to_owned();
        let password = std::mem::take(&mut self.form_password);
        let logging_in = !matches!(
            *self.login.lock().unwrap(),
            Login::LoggedOut | Login::Failed(_)
        );
        if !username.is_empty() {
            self.settings.archidekt_username = username.clone();
        }
        // Saved first: logging in rewrites the file from what's saved.
        self.save_settings(ctx);
        if !username.is_empty() && !password.is_empty() && !logging_in {
            self.log_in(ctx, username, password);
        } else if !logging_in {
            self.refresh_decks(ctx);
        }
        let email = self.form_manaleak_email.trim().to_owned();
        let manaleak_password = std::mem::take(&mut self.form_manaleak_password);
        if !email.is_empty()
            && !manaleak_password.is_empty()
            && self.pending_manaleak_email.is_none()
        {
            self.check_manaleak_login(ctx, email, manaleak_password);
        }
        self.view = if self.settings.archidekt_username.is_empty() {
            View::Search
        } else {
            View::Decks
        };
        self.focus_search = true;
        self.toasts.show(
            ctx,
            if self.settings.vim_mode {
                "All set. Press i to search, or ? for every key"
            } else {
                "All set. Type a search to begin"
            },
        );
    }
}

/// One step of the welcome: a numbered card with a heading, a line about it,
/// and its settings.
fn step(
    ui: &mut egui::Ui,
    number: usize,
    title: &str,
    about: &str,
    body: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(theme::bg_raised())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(10.0)
        .inner_margin(18)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(" {number} "))
                        .strong()
                        .color(theme::bg_dark())
                        .background_color(theme::accent()),
                );
                ui.label(RichText::new(title).size(20.0).color(theme::accent()));
            });
            ui.add_space(4.0);
            ui.label(RichText::new(about).weak());
            ui.add_space(10.0);
            body(ui);
        });
    ui.add_space(14.0);
}
