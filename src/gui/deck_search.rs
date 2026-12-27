//! Searching the open deck from the search box. In a deck, Tab in the search
//! box switches it between searching Scryfall and searching the deck's own
//! cards. Each keeps its own text, so switching back finds the query as it was.
//!
//! The deck is searched with Scryfall's own syntax (`t:creature mv<=1`) by
//! asking Scryfall: the query, limited to the deck's cards by name. Scryfall
//! cuts queries off at about 1,000 characters, so a deck takes a few.

use super::{ApiError, App, BASE, Card, SearchPage, TYPING_DELAY, View};
use crate::front_face;
use crate::vim::Mode;
use eframe::egui;
use reqwest::{Client, StatusCode};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The longest query sent; Scryfall ignores what's past about 1,000 characters.
const MAX_QUERY: usize = 990;
/// Between requests, as Scryfall asks.
const REQUEST_GAP: Duration = Duration::from_millis(100);

/// The deck search's latest answer from Scryfall.
#[derive(Default)]
pub(super) struct DeckMatches {
    /// The query and the cards (by lower-cased front-face name) it matched.
    found: Option<(String, HashSet<String>)>,
    /// The query being asked about, if any.
    asking: Option<String>,
    /// Scryfall couldn't read the query: the query, and why.
    error: Option<(String, String)>,
}

impl DeckMatches {
    /// Scryfall's reason the query can't be searched, if it can't.
    pub(super) fn error_for(&self, query: &str) -> Option<&str> {
        self.error
            .as_ref()
            .filter(|(q, _)| q == query.trim())
            .map(|(_, e)| e.as_str())
    }
}

impl App {
    /// The search box is searching the open deck, rather than Scryfall.
    pub(super) fn searching_deck(&self) -> bool {
        self.deck_search && matches!(self.results_view(), View::Deck { .. })
    }

    /// Tab: swap between searching Scryfall and searching the open deck.
    pub(super) fn toggle_deck_search(&mut self, ctx: &egui::Context) {
        if !matches!(self.results_view(), View::Deck { .. }) {
            return;
        }
        self.deck_search = !self.deck_search;
        *self.deck_matches.lock().unwrap() = DeckMatches::default();
        std::mem::swap(&mut self.query, &mut self.other_query);
        self.after_query_swap(ctx);
        self.show_from_top();
    }

    /// Tab, from anywhere but a dialog or a card page: type in the search
    /// bar, and in a deck, switch between searching it and Scryfall.
    pub(super) fn on_tab(&mut self, ctx: &egui::Context) {
        if matches!(self.view, View::Deck { .. }) {
            self.toggle_deck_search(ctx);
        }
        if !self.settings.vim_mode {
            self.focus_search = true;
        } else if self.vim.mode != Mode::Insert {
            let end = self.query.chars().count();
            self.vim.insert_at(&self.query, end);
            self.place_insert_cursor = true;
        }
    }

    /// Back to searching Scryfall, with its query, once the deck isn't in
    /// view; the deck's query is dropped.
    pub(super) fn end_deck_search_if_left(&mut self, ctx: &egui::Context) {
        if self.deck_search && !matches!(self.results_view(), View::Deck { .. }) {
            self.leave_deck_search(ctx);
        }
    }

    /// Searching Scryfall again, at once (e.g. Ctrl+6 back to a search).
    pub(super) fn leave_deck_search(&mut self, ctx: &egui::Context) {
        if !self.deck_search {
            return;
        }
        self.deck_search = false;
        self.query = std::mem::take(&mut self.other_query);
        self.after_query_swap(ctx);
    }

    /// The box's text was swapped: don't take it as typing, and put the
    /// cursor at its end.
    fn after_query_swap(&mut self, ctx: &egui::Context) {
        self.query_seen = self.query.clone();
        // Into the deck search with text already there: search it.
        self.query_changed_at = self.deck_search.then(Instant::now);
        let end = self.query.chars().count();
        self.vim.cursor = end;
        self.insert_cursor = end;
        let mut state =
            egui::text_edit::TextEditState::load(ctx, self.search_id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text_selection::CCursorRange::one(
                egui::text::CCursor::new(end),
            )));
        state.store(ctx, self.search_id);
    }

    /// The deck search, once a frame: ask Scryfall shortly after typing stops.
    pub(super) fn search_deck_as_you_type(&mut self, ctx: &egui::Context) {
        if self.query != self.query_seen {
            self.query_seen = self.query.clone();
            self.query_changed_at = Some(Instant::now());
        }
        let Some(at) = self.query_changed_at else {
            return;
        };
        let wait = TYPING_DELAY.saturating_sub(at.elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        self.query_changed_at = None;
        let query = self.query.trim().to_owned();
        if query.is_empty() {
            *self.deck_matches.lock().unwrap() = DeckMatches::default();
            self.show_from_top();
            return;
        }
        let names = self.deck_names();
        self.deck_matches.lock().unwrap().asking = Some(query.clone());
        let (client, matches, ctx) = (self.client.clone(), self.deck_matches.clone(), ctx.clone());
        self.runtime.spawn(async move {
            let outcome = search_deck(&client, &query, &names).await;
            let mut m = matches.lock().unwrap();
            // A newer query has been asked about since: drop this answer.
            if m.asking.as_deref() != Some(query.as_str()) {
                return;
            }
            m.asking = None;
            match outcome {
                Ok(found) => {
                    m.found = Some((query, found));
                    m.error = None;
                }
                Err(e) => m.error = Some((query, e)),
            }
            drop(m);
            ctx.request_repaint();
        });
    }

    /// The deck's different cards, by front-face name.
    fn deck_names(&self) -> Vec<String> {
        let results = self.results.lock().unwrap();
        let mut seen = HashSet::new();
        results
            .cards
            .iter()
            .filter(|c| !c.removed)
            .map(|c| front_face(&c.card.name).to_owned())
            .filter(|n| seen.insert(n.to_lowercase()))
            .collect()
    }

    /// Whether a deck card is shown by the deck search: all are until
    /// Scryfall has answered.
    pub(super) fn deck_search_filter(&self) -> Option<HashSet<String>> {
        if !self.searching_deck() || self.query.trim().is_empty() {
            return None;
        }
        let m = self.deck_matches.lock().unwrap();
        m.found.as_ref().map(|(_, found)| found.clone())
    }
}

/// Whether the deck search shows this card.
pub(super) fn shows(card: &Card, found: Option<&HashSet<String>>) -> bool {
    found.is_none_or(|f| f.contains(&front_face(&card.name).to_lowercase()))
}

/// The queries for `query` within these cards: as few as fit Scryfall's
/// length limit.
fn queries(query: &str, names: &[String]) -> Vec<String> {
    let head = format!("({query}) (");
    let mut queries = Vec::new();
    let mut current = head.clone();
    for name in names {
        let term = format!("!\"{}\"", name.replace('"', ""));
        let joined = if current.len() == head.len() {
            term.clone()
        } else {
            format!(" or {term}")
        };
        if current.len() + joined.len() + 1 > MAX_QUERY && current.len() > head.len() {
            queries.push(current + ")");
            current = format!("{head}{term}");
        } else {
            current.push_str(&joined);
        }
    }
    if current.len() > head.len() {
        queries.push(current + ")");
    }
    queries
}

/// The deck's cards that match: their front-face names, lower-cased. Err is
/// Scryfall's reason it can't search the query.
async fn search_deck(
    client: &Client,
    query: &str,
    names: &[String],
) -> std::result::Result<HashSet<String>, String> {
    let mut found = HashSet::new();
    for (i, q) in queries(query, names).into_iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(REQUEST_GAP).await;
        }
        let mut request = client.get(format!("{BASE}/cards/search")).query(&[
            ("q", q.as_str()),
            ("unique", "cards"),
            ("include_extras", "true"),
        ]);
        loop {
            let res = request.send().await.map_err(|e| e.to_string())?;
            let status = res.status();
            if status == StatusCode::NOT_FOUND {
                // None of these cards match.
                break;
            }
            if !status.is_success() {
                return Err(match res.json::<ApiError>().await {
                    Ok(err) => err.details,
                    Err(_) => format!("Scryfall returned {status}"),
                });
            }
            let page: SearchPage = res.json().await.map_err(|e| e.to_string())?;
            if let Some(warning) = page.warnings.first() {
                // Part of the query was ignored: likely still being typed.
                return Err(warning.clone());
            }
            found.extend(page.data.iter().map(|c| front_face(&c.name).to_lowercase()));
            match page.next_page {
                Some(next) => {
                    tokio::time::sleep(REQUEST_GAP).await;
                    request = client.get(next);
                }
                None => break,
            }
        }
    }
    Ok(found)
}

/// Shared between the window and the task asking Scryfall.
pub(super) type SharedMatches = Arc<Mutex<DeckMatches>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_long_decks() {
        let names: Vec<String> = (0..100).map(|i| format!("Card Number {i:03}")).collect();
        let queries = queries("t:creature mv<=1", &names);
        assert!(queries.len() > 1);
        for q in &queries {
            assert!(q.len() <= MAX_QUERY, "{} long", q.len());
            assert!(q.starts_with("(t:creature mv<=1) (!\"Card Number"));
            assert!(q.ends_with("\")"));
        }
        let all = queries.join(" ");
        assert!(names.iter().all(|n| all.contains(&format!("!\"{n}\""))));
        assert_eq!(
            super::queries("c:r", &["Lightning Bolt".into(), "Shock".into()]),
            ["(c:r) (!\"Lightning Bolt\" or !\"Shock\")"]
        );
    }

    #[test]
    fn shows_cards_scryfall_found() {
        let card: Card = serde_json::from_value(
            serde_json::json!({"id": "1", "name": "Delver of Secrets // Insectile Aberration"}),
        )
        .unwrap();
        assert!(shows(&card, None));
        let found: HashSet<String> = ["delver of secrets".to_owned()].into();
        assert!(shows(&card, Some(&found)));
        assert!(!shows(&card, Some(&HashSet::new())));
    }
}
