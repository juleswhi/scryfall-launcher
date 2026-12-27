//! Decks' Commander brackets, estimated by Commander Spellbook: the badge in
//! a deck's header and on each deck in the deck list, and the card counts
//! that come with them.
//!
//! Estimates are kept on disk by deck, with the deck's Archidekt update time,
//! so the deck list only asks again about decks that changed (or after a
//! week, as Commander Spellbook's lists change too).

use super::{App, COMMANDER, theme};
use crate::{
    archidekt::{self, DeckCards, DeckSummary},
    bracket::{self, Estimate},
};
use eframe::egui::{self, RichText, Sense};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;

/// How long an estimate is trusted for a deck that hasn't changed.
const FRESH_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Decks estimated at once for the deck list.
const AT_ONCE: usize = 3;

/// What's known about a deck: its card count and bracket.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Rating {
    /// Cards in the deck, commanders included, boards like the maybeboard not.
    pub cards: Option<u32>,
    pub estimate: Option<Estimate>,
    /// The deck's Archidekt update time when it was estimated.
    #[serde(default)]
    updated_at: String,
    /// When it was estimated, in seconds since 1970.
    #[serde(default)]
    checked: u64,
    #[serde(skip)]
    loading: bool,
    #[serde(skip)]
    failed: bool,
}

impl Rating {
    /// Worth asking about (again), for a deck last updated at `updated_at`.
    fn stale(&self, updated_at: &str, now: u64) -> bool {
        if self.loading || self.failed {
            return false;
        }
        self.estimate.is_none()
            || (!updated_at.is_empty() && self.updated_at != updated_at)
            || now.saturating_sub(self.checked) > FRESH_FOR.as_secs()
    }
}

/// Every deck's rating, shared by the window and the tasks estimating them.
#[derive(Clone)]
pub(super) struct Ratings {
    decks: Arc<Mutex<HashMap<u64, Rating>>>,
    slots: Arc<Semaphore>,
    file: Arc<PathBuf>,
}

impl Ratings {
    /// The ratings saved in the cache folder, if any.
    pub(super) fn load(cache: &Path) -> Self {
        let file = cache.join("brackets.json");
        let decks = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Ratings {
            decks: Arc::new(Mutex::new(decks)),
            slots: Arc::new(Semaphore::new(AT_ONCE)),
            file: Arc::new(file),
        }
    }

    pub(super) fn get(&self, id: u64) -> Option<Rating> {
        self.decks.lock().unwrap().get(&id).cloned()
    }

    /// Mark a deck as being estimated, keeping what's known meanwhile.
    fn start(&self, id: u64) {
        let mut decks = self.decks.lock().unwrap();
        let rating = decks.entry(id).or_default();
        rating.loading = true;
        rating.failed = false;
    }

    /// Estimate a deck from its cards, and keep the result.
    async fn estimate(&self, client: &Client, id: u64, updated_at: String, cards: DeckCards) {
        let outcome = if cards.count() == 0 {
            Ok(None)
        } else {
            let commanders = as_lines(&cards.commanders);
            let main = as_lines(&cards.main);
            bracket::estimate(client, &commanders, &main)
                .await
                .map(Some)
        };
        let mut decks = self.decks.lock().unwrap();
        let rating = decks.entry(id).or_default();
        rating.loading = false;
        match outcome {
            Ok(estimate) => {
                rating.cards = Some(cards.count());
                rating.estimate = estimate;
                rating.failed = false;
                if !updated_at.is_empty() {
                    rating.updated_at = updated_at;
                }
                rating.checked = now();
                self.save(&decks);
            }
            Err(_) => {
                rating.cards = Some(cards.count());
                rating.failed = true;
            }
        }
    }

    fn fail(&self, id: u64) {
        let mut decks = self.decks.lock().unwrap();
        let rating = decks.entry(id).or_default();
        rating.loading = false;
        rating.failed = true;
    }

    fn save(&self, decks: &HashMap<u64, Rating>) {
        let saved: HashMap<&u64, &Rating> =
            decks.iter().filter(|(_, r)| r.estimate.is_some()).collect();
        if let Ok(json) = serde_json::to_vec(&saved) {
            let _ = std::fs::write(&*self.file, json);
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn as_lines(cards: &[(String, u32)]) -> Vec<bracket::Line<'_>> {
    cards
        .iter()
        .map(|(name, quantity)| bracket::Line {
            name,
            quantity: *quantity,
        })
        .collect()
}

/// The deck being opened, to estimate once its cards are in.
pub(super) struct OpenDeck {
    id: u64,
    ratings: Ratings,
    client: Client,
    runtime: tokio::runtime::Handle,
    done: bool,
}

impl OpenDeck {
    pub(super) fn loaded(mut self, entries: &[archidekt::DeckEntry], ctx: &egui::Context) {
        self.done = true;
        let (id, ratings, client, cards, ctx) = (
            self.id,
            self.ratings.clone(),
            self.client.clone(),
            deck_cards(entries),
            ctx.clone(),
        );
        self.runtime.spawn(async move {
            ratings.estimate(&client, id, String::new(), cards).await;
            ctx.request_repaint();
        });
    }
}

impl Drop for OpenDeck {
    /// The deck didn't load (or something else was opened first): stop
    /// showing it as being estimated.
    fn drop(&mut self) {
        if !self.done
            && let Some(rating) = self.ratings.decks.lock().unwrap().get_mut(&self.id)
        {
            rating.loading = false;
        }
    }
}

/// The deck view's cards, as the estimate wants them.
fn deck_cards(entries: &[archidekt::DeckEntry]) -> DeckCards {
    let mut cards = DeckCards {
        commanders: Vec::new(),
        main: Vec::new(),
    };
    for e in entries.iter().filter(|e| e.in_deck) {
        let line = (e.card.name.clone(), e.quantity);
        if e.section == COMMANDER {
            cards.commanders.push(line);
        } else {
            cards.main.push(line);
        }
    }
    cards
}

impl App {
    /// Estimate the decks in the list that haven't been, or have changed
    /// since, a few at a time.
    pub(super) fn rate_decks(&self, ctx: &egui::Context, list: &[DeckSummary]) {
        let now = now();
        let stale: Vec<&DeckSummary> = {
            let decks = self.ratings.decks.lock().unwrap();
            list.iter()
                .filter(|d| decks.get(&d.id).is_none_or(|r| r.stale(&d.updated_at, now)))
                .collect()
        };
        for deck in stale {
            self.ratings.start(deck.id);
            let (ratings, client, account, ctx) = (
                self.ratings.clone(),
                self.client.clone(),
                self.current_account(),
                ctx.clone(),
            );
            let (id, updated_at) = (deck.id, deck.updated_at.clone());
            self.runtime.spawn(async move {
                let Ok(_slot) = ratings.slots.acquire().await else {
                    return;
                };
                match archidekt::deck_cards(&client, account.as_deref(), id).await {
                    Ok(cards) => ratings.estimate(&client, id, updated_at, cards).await,
                    Err(_) => ratings.fail(id),
                }
                ctx.request_repaint();
            });
        }
    }

    /// Estimate the open deck again once its cards have loaded (it may have
    /// been edited).
    pub(super) fn rate_open_deck(&self, id: u64) -> OpenDeck {
        self.ratings.start(id);
        OpenDeck {
            id,
            ratings: self.ratings.clone(),
            client: self.client.clone(),
            runtime: self.runtime.clone(),
            done: false,
        }
    }

    /// The badge in a deck's header: why on hover, Commander Spellbook on click.
    pub(super) fn bracket_label(&self, ui: &mut egui::Ui, id: u64) {
        let rating = self.ratings.get(id);
        ui.add_space(8.0);
        let Some(response) = badge(ui, rating.as_ref(), 15.0) else {
            return;
        };
        let response = response.on_hover_ui(|ui| explain(ui, rating.as_ref(), true));
        if response.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(bracket::SITE));
        }
    }
}

/// "Bracket 3+" on its bracket's colour, or a placeholder while it's worked
/// out or if it couldn't be. Nothing for an empty deck.
pub(super) fn badge(
    ui: &mut egui::Ui,
    rating: Option<&Rating>,
    size: f32,
) -> Option<egui::Response> {
    let rating = rating?;
    let Some(estimate) = &rating.estimate else {
        let text = if rating.loading {
            "Bracket …"
        } else if rating.failed {
            "Bracket ?"
        } else {
            return None;
        };
        return Some(
            ui.add(egui::Label::new(RichText::new(text).size(size).weak()).sense(Sense::click())),
        );
    };
    let tag = estimate.tag;
    let text = match tag.brackets() {
        Some(range) => format!("Bracket {range}"),
        None => "No bracket".to_owned(),
    };
    let frame = egui::Frame::new()
        .fill(colour(tag.level()))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 2));
    let inner = frame.show(ui, |ui| {
        ui.add(
            egui::Label::new(RichText::new(text).size(size).strong().color(theme::bg()))
                .sense(Sense::click()),
        )
    });
    Some(inner.inner.union(inner.response))
}

/// Why the deck is in its bracket.
pub(super) fn explain(ui: &mut egui::Ui, rating: Option<&Rating>, clickable: bool) {
    ui.set_max_width(360.0);
    let Some(rating) = rating else { return };
    let Some(estimate) = &rating.estimate else {
        ui.label(if rating.loading {
            "Asking Commander Spellbook for the bracket…"
        } else {
            "Commander Spellbook couldn't estimate the bracket. Reopen the deck to try again."
        });
        return;
    };
    let tag = estimate.tag;
    ui.label(RichText::new(tag.name()).strong().color(theme::accent()));
    ui.label(tag.description());
    if !estimate.reasons.is_empty() {
        ui.add_space(4.0);
        for reason in &estimate.reasons {
            ui.label(format!("• {reason}"));
        }
    }
    for (title, cards) in [
        ("Game changers", &estimate.game_changers),
        ("Banned", &estimate.banned),
    ] {
        if !cards.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{title}: {}", cards.join(", "))).weak());
        }
    }
    ui.add_space(4.0);
    let source = if clickable {
        "Estimated by Commander Spellbook. Click to open it."
    } else {
        "Estimated by Commander Spellbook."
    };
    ui.label(RichText::new(source).weak());
}

/// Green for bracket 1 through red for 4+, purple for none (banned cards).
pub(super) fn colour(level: u8) -> egui::Color32 {
    match level {
        1 => egui::Color32::from_rgb(0x8a, 0xc9, 0x7a),
        2 => egui::Color32::from_rgb(0x7a, 0xb8, 0xd9),
        3 => egui::Color32::from_rgb(0xe8, 0xc0, 0x5a),
        4 => egui::Color32::from_rgb(0xe0, 0x7a, 0x5f),
        _ => egui::Color32::from_rgb(0xb4, 0x8e, 0xd6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_again_after_changes() {
        let rating = Rating {
            cards: Some(100),
            estimate: Some(Estimate {
                tag: bracket::Tag::Core,
                reasons: Vec::new(),
                game_changers: Vec::new(),
                banned: Vec::new(),
            }),
            updated_at: "2026-12-01".into(),
            checked: 1_000,
            ..Rating::default()
        };
        assert!(!rating.stale("2026-12-01", 1_000 + 60));
        assert!(rating.stale("2026-12-02", 1_000 + 60));
        assert!(rating.stale("2026-12-01", 1_000 + FRESH_FOR.as_secs() + 1));
        // The deck view doesn't know the update time: keep what's there.
        assert!(!rating.stale("", 1_000 + 60));
        let loading = Rating {
            loading: true,
            ..Rating::default()
        };
        assert!(!loading.stale("2026-12-01", 0));
    }
}
