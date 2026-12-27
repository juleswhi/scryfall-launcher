//! Ctrl+6 switches to the previous view and back, like Vim's Ctrl-^ for the
//! alternate file: the last search, deck, deck list or buy list, with the
//! card that was highlighted there.

use super::{App, Status, Trigger, View};
use crate::archidekt::DeckSummary;
use eframe::egui;

/// Where the window was: a list view and what was highlighted in it.
pub(super) struct Place {
    /// Never `View::Card`: a card page belongs to the list it was opened from.
    view: View,
    /// The search text, for the search view.
    query: String,
    /// The highlighted card (or deck, in the deck list).
    cursor: usize,
    /// The deck's section filter, for a deck.
    filter: Option<String>,
}

impl App {
    /// Note the current place, once a frame. When the view has changed, the
    /// place before becomes the alternate.
    pub(super) fn track_place(&mut self) {
        let view = self.results_view().clone();
        let here = Place {
            cursor: if view == View::Decks {
                self.deck_cursor
            } else {
                self.card_cursor
            },
            view,
            query: self.query.clone(),
            filter: self.deck_filter.clone(),
        };
        match &self.place {
            Some(place) if place.view != here.view => self.alternate = self.place.replace(here),
            _ => self.place = Some(here),
        }
    }

    /// Ctrl+6: go back to the alternate place, which reloads its list.
    pub(super) fn switch_to_alternate(&mut self, ctx: &egui::Context) {
        let Some(place) = self.alternate.take() else {
            self.toasts.show(ctx, "No previous view to switch to yet");
            return;
        };
        match place.view.clone() {
            View::Search => {
                self.leave_deck_search(ctx);
                self.query = place.query;
                self.query_seen = self.query.clone();
                self.query_changed_at = None;
                if self.full_query().is_empty() {
                    self.reset_results();
                    self.results.lock().unwrap().status = Status::Idle;
                    self.view = View::Search;
                } else {
                    self.start_search(ctx, Trigger::Enter);
                }
            }
            View::Decks => {
                self.show_decks(ctx);
                self.deck_cursor = place.cursor;
                return;
            }
            View::Deck { id, name } => {
                self.open_deck(ctx, &DeckSummary::new(id, &name));
                self.deck_filter = place.filter;
            }
            View::BuyList => self.open_buy_list(ctx),
            View::Card => return,
        }
        // The cards arrive over time: see `restore_cursor`.
        self.pending_cursor = Some(place.cursor);
    }

    /// Put the highlight back where it was once the list has that many cards
    /// (or on the last one, if it has fewer now). Called by the grid with the
    /// number of cards shown.
    pub(super) fn restore_cursor(&mut self, shown: usize, loading: bool) {
        let Some(want) = self.pending_cursor else {
            return;
        };
        if shown > want || !loading {
            self.card_cursor = want.min(shown.saturating_sub(1));
            self.scroll_to_cursor = true;
            self.pending_cursor = None;
        }
    }
}
