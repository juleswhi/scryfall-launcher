//! Archidekt decks: list a user's public decks and show one, grouped by section.
//!
//! Archidekt cards carry their Scryfall printing id, so card data, prices and
//! images all come from Scryfall and share the search cache.

use super::{Card, Fetcher, Identifier, Image, Result, format_total, scryfall_collection};
use reqwest::Client;
use serde::Deserialize;
use std::{collections::HashMap, path::Path};

const API: &str = "https://archidekt.com/api";

/// Mainboard sections, in display order.
const TYPE_SECTIONS: &[&str] = &[
    "Creature",
    "Planeswalker",
    "Battle",
    "Instant",
    "Sorcery",
    "Artifact",
    "Enchantment",
    "Land",
];
/// When a card has several types, the first match here decides its section,
/// so an Artifact Creature is a Creature and an Artifact Land is a Land.
const TYPE_PRECEDENCE: &[&str] = &[
    "Creature",
    "Land",
    "Planeswalker",
    "Battle",
    "Instant",
    "Sorcery",
    "Artifact",
    "Enchantment",
];

#[derive(Debug, Deserialize)]
struct Owner {
    username: String,
}

#[derive(Debug, Deserialize)]
pub struct DeckSummary {
    id: u64,
    name: String,
    size: u32,
    #[serde(rename = "updatedAt")]
    updated_at: String,
    owner: Owner,
}

impl DeckSummary {
    /// A line for a picker, ending in the deck id so the choice can be mapped
    /// back (see `parse_deck_id`).
    ///
    /// Launchers like noctalia substitute the chosen line into a shell
    /// command, possibly unquoted, so characters the shell treats specially are
    /// swapped for lookalikes and the line still survives as plain words.
    pub fn menu_line(&self) -> String {
        let date = self.updated_at.get(..10).unwrap_or(&self.updated_at);
        let name: String = self
            .name
            .chars()
            .filter_map(|c| match c {
                '\'' | '`' => Some('’'),
                '"' => Some('”'),
                '&' => Some('+'),
                '#' => Some('＃'),
                '$' => Some('＄'),
                '~' => Some('～'),
                '(' | '[' | '{' | '<' => Some('⟨'),
                ')' | ']' | '}' | '>' => Some('⟩'),
                ';' | '|' | '\\' => Some('-'),
                '*' | '?' | '!' => None,
                c if c.is_control() => Some(' '),
                c => Some(c),
            })
            .collect();
        format!("{name} · {} cards · {date} · {}", self.size, self.id)
    }
}

/// Accepts a bare id, a URL like https://archidekt.com/decks/123456/name, or a
/// line from `menu_line` (whose last word is the id).
pub fn parse_deck_id(arg: &str) -> Option<u64> {
    if let Some((_, rest)) = arg.split_once("/decks/") {
        return rest.split(['/', '?', '#']).next()?.parse().ok();
    }
    arg.split_whitespace().last()?.parse().ok()
}

#[derive(Debug, Deserialize)]
struct DeckPage {
    next: Option<String>,
    results: Vec<DeckSummary>,
}

/// The user's public decks, most recently updated first. Private decks need a
/// login and aren't returned.
pub async fn list_decks(client: &Client, user: &str) -> Result<Vec<DeckSummary>> {
    let mut decks = Vec::new();
    let mut request = client.get(format!("{API}/decks/v3/")).query(&[
        ("ownerUsername", user),
        ("orderBy", "-updatedAt"),
        ("pageSize", "50"),
    ]);
    loop {
        let page: DeckPage = request.send().await?.error_for_status()?.json().await?;
        decks.extend(page.results);
        match page.next {
            Some(next) => request = client.get(next),
            None => break,
        }
    }
    // The owner filter isn't an exact match, so drop other users' decks.
    decks.retain(|d| d.owner.username.eq_ignore_ascii_case(user));
    Ok(decks)
}

#[derive(Debug, Deserialize)]
struct Category {
    name: String,
    #[serde(rename = "isPremier")]
    is_premier: bool,
    #[serde(rename = "includedInDeck")]
    included_in_deck: bool,
}

#[derive(Debug, Deserialize)]
struct DeckCardInfo {
    /// Scryfall printing id.
    uid: String,
}

#[derive(Debug, Deserialize)]
struct DeckCard {
    quantity: u32,
    #[serde(default)]
    categories: Option<Vec<String>>,
    card: DeckCardInfo,
}

#[derive(Debug, Deserialize)]
struct Deck {
    name: String,
    categories: Vec<Category>,
    cards: Vec<DeckCard>,
}

/// Scryfall cards by printing id.
async fn scryfall_cards(client: &Client, ids: &[&str]) -> Result<HashMap<String, Card>> {
    let identifiers = ids.iter().map(|id| Identifier::Id { id }).collect();
    let cards = scryfall_collection(client, identifiers).await?;
    Ok(cards.into_iter().map(|c| (c.id.clone(), c)).collect())
}

/// Where a card goes: commander first, then the mainboard by type, then
/// boards that aren't part of the deck (sideboard, maybeboard...).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Section {
    Commander,
    Main(usize),
    Other,
    Board(String),
}

impl Section {
    fn label(&self) -> &str {
        match self {
            Section::Commander => "Commander",
            Section::Main(i) => TYPE_SECTIONS[*i],
            Section::Other => "Other",
            Section::Board(name) => name,
        }
    }

    fn for_card(card: &DeckCard, type_line: &str, categories: &HashMap<&str, &Category>) -> Self {
        let cats: Vec<&Category> = card
            .categories
            .iter()
            .flatten()
            .filter_map(|c| categories.get(c.as_str()).copied())
            .collect();
        if let Some(board) = cats.iter().find(|c| !c.included_in_deck) {
            return Section::Board(board.name.clone());
        }
        if cats.iter().any(|c| c.is_premier) {
            return Section::Commander;
        }
        // Double-faced cards are sectioned by their front face.
        let front = type_line.split("//").next().unwrap_or_default();
        TYPE_PRECEDENCE
            .iter()
            .find(|t| front.contains(*t))
            .and_then(|t| TYPE_SECTIONS.iter().position(|s| s == t))
            .map_or(Section::Other, Section::Main)
    }
}

/// Fetch a deck and its images, ordered by section and then name.
pub async fn fetch_deck(client: &Client, id: u64, cache: &Path) -> Result<Vec<Image>> {
    let deck: Deck = client
        .get(format!("{API}/decks/{id}/"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let mut ids: Vec<&str> = deck.cards.iter().map(|c| c.card.uid.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    let cards = scryfall_cards(client, &ids).await?;
    let categories: HashMap<&str, &Category> = deck
        .categories
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();

    let mut entries: Vec<(Section, &Card, u32)> = deck
        .cards
        .iter()
        .filter_map(|dc| {
            let card = cards.get(&dc.card.uid)?;
            Some((
                Section::for_card(dc, &card.type_line, &categories),
                card,
                dc.quantity,
            ))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));

    let (mut count, mut total) = (0, 0.0);
    for (section, card, qty) in &entries {
        if !matches!(section, Section::Board(_)) {
            count += qty;
            total += card.prices.value() * f64::from(*qty);
        }
    }
    eprintln!("{}: {count} cards, {}", deck.name, format_total(total));

    let mut fetcher = Fetcher::new(client, cache);
    for (section, card, qty) in &entries {
        let qty = if *qty > 1 {
            format!("{qty}x ")
        } else {
            String::new()
        };
        fetcher.add(card, &format!("[{}] {qty}", section.label()));
    }
    fetcher.finish().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_deck_ids() {
        assert_eq!(parse_deck_id("7031486"), Some(7031486));
        assert_eq!(
            parse_deck_id("https://archidekt.com/decks/7031486/buffs_by_hans"),
            Some(7031486)
        );
        assert_eq!(
            parse_deck_id("https://archidekt.com/decks/7031486#main"),
            Some(7031486)
        );
        assert_eq!(parse_deck_id("https://example.com/"), None);
        assert_eq!(parse_deck_id("Some deck"), None);
    }

    #[test]
    fn menu_line_round_trips() {
        let deck = DeckSummary {
            id: 42,
            name: "Bob's $(rm -rf ~) #1 & co; [x]".into(),
            size: 100,
            updated_at: "2025-01-15T18:48:33Z".into(),
            owner: Owner {
                username: "me".into(),
            },
        };
        let line = deck.menu_line();
        assert!(
            !line.contains(['\'', '$', '(', '#', '&', ';', '[', '~']),
            "{line}"
        );
        assert_eq!(parse_deck_id(&line), Some(42));
        // An unquoted shell substitution splits the line into words.
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(parse_deck_id(&words.join(" ")), Some(42));
    }
}
