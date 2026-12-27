//! Archidekt decks: list a user's public decks and show one, grouped by section.
//!
//! Archidekt cards carry their Scryfall printing id, so card data, prices and
//! images all come from Scryfall and share the search cache.

use super::{Card, Fetcher, Identifier, Image, Result, format_total, scryfall_collection};
use reqwest::{Client, RequestBuilder, Response, StatusCode, header::AUTHORIZATION};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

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

#[derive(Debug, Default, Clone, Deserialize)]
struct Owner {
    #[serde(default)]
    username: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeckSummary {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub size: u32,
    #[serde(rename = "updatedAt", default)]
    pub updated_at: String,
    #[serde(default)]
    owner: Owner,
    #[serde(default)]
    pub private: bool,
}

/// Formats a new deck can be, with Archidekt's ids for them (checked
/// against public decks of each format).
pub const FORMATS: &[(&str, u32)] = &[
    ("Commander", 3),
    ("Standard", 1),
    ("Pioneer", 15),
    ("Modern", 2),
    ("Legacy", 4),
    ("Vintage", 5),
    ("Pauper", 6),
    ("Brawl", 13),
    ("Oathbreaker", 14),
];

/// The body for creating a deck.
#[derive(Serialize)]
struct NewDeck<'a> {
    name: &'a str,
    #[serde(rename = "deckFormat")]
    deck_format: u32,
    private: bool,
    description: &'a str,
}

impl DeckSummary {
    /// A deck just created, before the deck list has been reloaded.
    pub fn new(id: u64, name: &str) -> DeckSummary {
        DeckSummary {
            id,
            name: name.to_owned(),
            size: 0,
            updated_at: String::new(),
            owner: Owner::default(),
            private: false,
        }
    }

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
    /// Archidekt's id for the printing.
    id: u64,
    /// Scryfall printing id.
    uid: String,
    #[serde(rename = "oracleCard", default)]
    oracle: Option<OracleCard>,
}

#[derive(Debug, Default, Deserialize)]
struct OracleCard {
    #[serde(default)]
    name: String,
    /// e.g. ["Artifact", "Creature"].
    #[serde(default)]
    types: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DeckCard {
    /// The deck relation id, which edits refer to.
    id: u64,
    quantity: u32,
    #[serde(default)]
    categories: Option<Vec<String>>,
    card: DeckCardInfo,
    #[serde(default = "normal", deserialize_with = "normal_if_null")]
    modifier: String,
    #[serde(default)]
    label: Option<String>,
    // Archidekt sends null for these on some (older) decks.
    #[serde(default, deserialize_with = "default_if_null")]
    companion: bool,
    #[serde(
        rename = "flippedDefault",
        default,
        deserialize_with = "default_if_null"
    )]
    flipped_default: bool,
    #[serde(rename = "customCmc", default)]
    custom_cmc: Option<serde_json::Value>,
    /// Removed cards stay in the response with this set.
    #[serde(rename = "deletedAt", default)]
    deleted_at: Option<String>,
}

fn normal() -> String {
    "Normal".into()
}

fn default_if_null<'de, D, T>(d: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn normal_if_null<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(normal))
}

#[derive(Debug, Deserialize)]
struct Deck {
    name: String,
    categories: Vec<Category>,
    cards: Vec<DeckCard>,
}

impl Deck {
    /// The deck's (main deck, not sideboard etc.) entry for a printing, or
    /// failing that, with `name`, for any printing of the card.
    fn find(&self, scryfall_id: &str, name: Option<&str>) -> Option<&DeckCard> {
        let excluded: Vec<&str> = self
            .categories
            .iter()
            .filter(|c| !c.included_in_deck)
            .map(|c| c.name.as_str())
            .collect();
        let counted = |dc: &&DeckCard| {
            !dc.categories
                .iter()
                .flatten()
                .any(|c| excluded.contains(&c.as_str()))
        };
        let same_name = |dc: &&DeckCard| {
            let Some(name) = name else { return false };
            let theirs = dc.card.oracle.as_ref().map_or("", |o| o.name.as_str());
            // Double-faced cards may be named by their front face alone.
            let front = |n: &str| n.split(" // ").next().unwrap_or(n).to_owned();
            !theirs.is_empty()
                && (theirs.eq_ignore_ascii_case(name)
                    || front(theirs).eq_ignore_ascii_case(&front(name)))
        };
        self.cards
            .iter()
            .filter(counted)
            .find(|dc| dc.card.uid == scryfall_id)
            .or_else(|| self.cards.iter().filter(counted).find(same_name))
    }

    /// The deck's commander category: the one Archidekt marks as premier.
    fn commander_category(&self) -> &str {
        self.categories
            .iter()
            .find(|c| c.is_premier)
            .map_or("Commander", |c| c.name.as_str())
    }

    fn cards_in_deck(&self) -> impl Iterator<Item = &DeckCard> {
        self.cards.iter().filter(|dc| dc.deleted_at.is_none())
    }

    async fn fetch(client: &Client, account: Option<&Account>, id: u64) -> Result<Deck> {
        let url = format!("{API}/decks/{id}/");
        let res = match account {
            // Private decks need the login.
            Some(account) => account.send(|c| c.get(&url)).await?,
            None => client.get(&url).send().await?.error_for_status()?,
        };
        let mut deck: Deck = res.json().await?;
        deck.cards.retain(|c| c.deleted_at.is_none());
        Ok(deck)
    }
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
    pub fn label(&self) -> &str {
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
    let deck = Deck::fetch(client, None, id).await?;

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

/// What an edit needs to know about a card already in a deck. The display
/// fields are sent back unchanged so an edit only changes the quantity.
#[derive(Debug, Clone)]
pub struct EntryRef {
    relation_id: u64,
    card_id: u64,
    categories: Vec<String>,
    modifier: String,
    label: Option<String>,
    companion: bool,
    flipped_default: bool,
    custom_cmc: Option<serde_json::Value>,
}

impl EntryRef {
    /// An entry for tests elsewhere.
    #[cfg(test)]
    pub fn sample() -> Self {
        EntryRef {
            relation_id: 1,
            card_id: 1,
            categories: Vec::new(),
            modifier: normal(),
            label: None,
            companion: false,
            flipped_default: false,
            custom_cmc: None,
        }
    }

    fn new(dc: &DeckCard) -> Self {
        EntryRef {
            relation_id: dc.id,
            card_id: dc.card.id,
            categories: dc.categories.clone().unwrap_or_default(),
            modifier: dc.modifier.clone(),
            label: dc.label.clone(),
            companion: dc.companion,
            flipped_default: dc.flipped_default,
            custom_cmc: dc.custom_cmc.clone(),
        }
    }
}

/// A card in a deck, for the window's deck view.
pub struct DeckEntry {
    pub entry: EntryRef,
    pub quantity: u32,
    /// e.g. "Creature", "Commander" or "Maybeboard".
    pub section: String,
    /// False for boards that aren't part of the deck (sideboard, maybeboard).
    pub in_deck: bool,
    pub card: Card,
}

pub struct LoadedDeck {
    pub entries: Vec<DeckEntry>,
}

/// The names of a deck's cards and how many of each, without boards like the
/// maybeboard: its commanders, then the rest.
pub struct DeckCards {
    pub commanders: Vec<(String, u32)>,
    pub main: Vec<(String, u32)>,
}

impl DeckCards {
    /// How many cards, commanders included.
    pub fn count(&self) -> u32 {
        self.commanders
            .iter()
            .chain(&self.main)
            .map(|(_, n)| n)
            .sum()
    }
}

/// A deck's card names, straight from Archidekt (quicker than `load_deck`,
/// which also asks Scryfall about every card).
pub async fn deck_cards(client: &Client, account: Option<&Account>, id: u64) -> Result<DeckCards> {
    let deck = Deck::fetch(client, account, id).await?;
    let categories: HashMap<&str, &Category> = deck
        .categories
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();
    let mut cards = DeckCards {
        commanders: Vec::new(),
        main: Vec::new(),
    };
    for dc in &deck.cards {
        let Some(oracle) = dc.card.oracle.as_ref().filter(|o| !o.name.is_empty()) else {
            continue;
        };
        let line = (oracle.name.clone(), dc.quantity);
        match Section::for_card(dc, &oracle.types.join(" "), &categories) {
            Section::Board(_) => {}
            Section::Commander => cards.commanders.push(line),
            _ => cards.main.push(line),
        }
    }
    Ok(cards)
}

/// A deck's cards with their Scryfall data, ordered by section and then name.
pub async fn load_deck(client: &Client, account: Option<&Account>, id: u64) -> Result<LoadedDeck> {
    let deck = Deck::fetch(client, account, id).await?;
    let mut ids: Vec<&str> = deck.cards.iter().map(|c| c.card.uid.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    let cards = scryfall_cards(client, &ids).await?;
    let categories: HashMap<&str, &Category> = deck
        .categories
        .iter()
        .map(|c| (c.name.as_str(), c))
        .collect();

    let mut entries: Vec<(Section, DeckEntry)> = deck
        .cards
        .iter()
        .filter_map(|dc| {
            let card = cards.get(&dc.card.uid)?;
            let section = Section::for_card(dc, &card.type_line, &categories);
            let entry = DeckEntry {
                entry: EntryRef::new(dc),
                quantity: dc.quantity,
                section: section.label().to_owned(),
                in_deck: !matches!(section, Section::Board(_)),
                card: card.clone(),
            };
            Some((section, entry))
        })
        .collect();
    entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.card.name.cmp(&b.1.card.name))
    });
    Ok(LoadedDeck {
        entries: entries.into_iter().map(|(_, e)| e).collect(),
    })
}

/// Archidekt's tokens last about an hour; log in again a little before that.
const TOKEN_LIFETIME: Duration = Duration::from_secs(50 * 60);

/// A logged-in Archidekt account, for private decks and editing.
///
/// Archidekt has no documented API: these are the endpoints its own site uses
/// (as other open-source tools do), so they may change without notice.
pub struct Account {
    client: Client,
    username: String,
    password: String,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
}

#[derive(Serialize)]
struct Login<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct LoginResponse {
    access_token: String,
    user: Option<Owner>,
}

impl Account {
    pub fn new(client: &Client, username: &str, password: &str) -> Self {
        Account {
            client: client.clone(),
            username: username.to_owned(),
            password: password.to_owned(),
            token: tokio::sync::Mutex::new(None),
        }
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// Log in, returning the username as Archidekt spells it.
    pub async fn login(&self) -> Result<String> {
        let mut token = self.token.lock().await;
        let (access, username) = self.request_token().await?;
        *token = Some((access, Instant::now()));
        Ok(username)
    }

    async fn request_token(&self) -> Result<(String, String)> {
        let res = self
            .client
            .post(format!("{API}/rest-auth/login/"))
            .json(&Login {
                username: &self.username,
                password: &self.password,
            })
            .send()
            .await?;
        if matches!(
            res.status(),
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED
        ) {
            return Err("Archidekt didn't accept that username and password".into());
        }
        let body: LoginResponse = res.error_for_status()?.json().await?;
        let username = body
            .user
            .map(|u| u.username)
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| self.username.clone());
        Ok((body.access_token, username))
    }

    /// A token less than `TOKEN_LIFETIME` old, logging in for a new one if
    /// needed (or if `renew`).
    async fn token(&self, renew: bool) -> Result<String> {
        let mut token = self.token.lock().await;
        if let Some((access, at)) = token.as_ref()
            && !renew
            && at.elapsed() < TOKEN_LIFETIME
        {
            return Ok(access.clone());
        }
        let (access, _) = self.request_token().await?;
        *token = Some((access.clone(), Instant::now()));
        Ok(access)
    }

    /// Send an authenticated request, logging in again once if the token
    /// has expired. Errors include Archidekt's response for diagnosis.
    async fn send(&self, build: impl Fn(&Client) -> RequestBuilder) -> Result<Response> {
        let mut renew = false;
        loop {
            let token = self.token(renew).await?;
            let res = build(&self.client)
                .header(AUTHORIZATION, format!("JWT {token}"))
                .send()
                .await?;
            let status = res.status();
            if status == StatusCode::UNAUTHORIZED && !renew {
                renew = true;
                continue;
            }
            if !status.is_success() {
                let body = res.text().await.unwrap_or_default();
                let body: String = body.trim().chars().take(300).collect();
                return Err(format!("Archidekt returned {status}: {body}").into());
            }
            return Ok(res);
        }
    }

    /// The account's decks, private ones included, most recently updated
    /// first. Falls back to the public listing if Archidekt's own-decks
    /// endpoint doesn't answer as expected.
    pub async fn decks(&self) -> Result<Vec<DeckSummary>> {
        match self.own_decks().await {
            Ok(mut decks) if !decks.is_empty() => {
                decks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                Ok(decks)
            }
            Ok(_) => list_decks(&self.client, &self.username).await,
            Err(e) => {
                eprintln!("couldn't list own decks ({e}); showing public decks");
                list_decks(&self.client, &self.username).await
            }
        }
    }

    async fn own_decks(&self) -> Result<Vec<DeckSummary>> {
        let mut decks = Vec::new();
        let mut url = format!("{API}/decks/curated/self/");
        loop {
            let page: DeckPage = self.send(|c| c.get(&url)).await?.json().await?;
            decks.extend(page.results);
            match page.next {
                Some(next) => url = next,
                None => return Ok(decks),
            }
        }
    }

    /// Make a new, empty deck. Returns its id.
    pub async fn create_deck(&self, name: &str, format: u32, private: bool) -> Result<u64> {
        #[derive(Deserialize)]
        struct Created {
            id: u64,
        }
        let url = format!("{API}/decks/v2/");
        let body = NewDeck {
            name,
            deck_format: format,
            private,
            description: "",
        };
        let created: Created = self
            .send(|c| c.post(&url).json(&body))
            .await?
            .json()
            .await?;
        Ok(created.id)
    }

    /// Add one copy of a Scryfall printing to a deck: bumps the quantity if
    /// the printing is already in the deck itself, otherwise adds it
    /// uncategorised. Returns the new quantity.
    pub async fn add_card(&self, deck_id: u64, scryfall_id: &str) -> Result<u32> {
        let deck = Deck::fetch(&self.client, Some(self), deck_id).await?;
        if let Some(dc) = deck.find(scryfall_id, None) {
            let quantity = dc.quantity + 1;
            self.set_quantity(deck_id, &EntryRef::new(dc), quantity)
                .await?;
            return Ok(quantity);
        }

        let card_id = self.card_id(scryfall_id).await?;
        self.modify(
            deck_id,
            Action {
                action: "add",
                cardid: card_id,
                custom_card_id: None,
                categories: &[],
                patch_id: patch_id(),
                modifications: Modifications::new(1),
                deck_relation_id: None,
            },
        )
        .await?;
        Ok(1)
    }

    /// Take one copy of a card out of a deck: this printing if the deck has
    /// it, otherwise any printing of a card called `name`. Returns how many
    /// are left, or None if the deck doesn't have the card.
    pub async fn remove_one(
        &self,
        deck_id: u64,
        scryfall_id: &str,
        name: &str,
    ) -> Result<Option<u32>> {
        let deck = Deck::fetch(&self.client, Some(self), deck_id).await?;
        let Some(dc) = deck.find(scryfall_id, Some(name)) else {
            return Ok(None);
        };
        let left = dc.quantity.saturating_sub(1);
        self.set_quantity(deck_id, &EntryRef::new(dc), left).await?;
        Ok(Some(left))
    }

    /// Make a deck entry the deck's commander, or stop it being one. Making
    /// one with `replace` first demotes any other commanders; without it the
    /// card joins them (for partners and backgrounds).
    pub async fn set_commander(
        &self,
        deck_id: u64,
        entry: &EntryRef,
        make: bool,
        replace: bool,
    ) -> Result<()> {
        // Read the deck now, so edits made elsewhere aren't undone.
        let deck = Deck::fetch(&self.client, Some(self), deck_id).await?;
        let premier = deck.commander_category().to_owned();
        let is_commander = |dc: &DeckCard| dc.categories.iter().flatten().any(|c| *c == premier);
        let this = deck
            .cards_in_deck()
            .find(|dc| dc.id == entry.relation_id)
            .ok_or("the card is no longer in the deck")?;
        if make {
            if replace {
                for other in deck
                    .cards_in_deck()
                    .filter(|dc| dc.id != this.id && is_commander(dc))
                {
                    let categories = demoted(other, &premier, &deck);
                    self.modify_entry(deck_id, &EntryRef::new(other), &categories, other.quantity)
                        .await?;
                }
            }
            if !is_commander(this) {
                self.modify_entry(deck_id, &EntryRef::new(this), &[premier], this.quantity)
                    .await?;
            }
        } else if is_commander(this) {
            let categories = demoted(this, &premier, &deck);
            self.modify_entry(deck_id, &EntryRef::new(this), &categories, this.quantity)
                .await?;
        }
        Ok(())
    }

    /// Set how many copies of a deck entry there are; 0 removes it.
    pub async fn set_quantity(&self, deck_id: u64, entry: &EntryRef, quantity: u32) -> Result<()> {
        self.modify_entry(deck_id, entry, &entry.categories, quantity)
            .await
    }

    /// Change an entry's categories and quantity (0 removes it), keeping the
    /// rest as it is.
    async fn modify_entry(
        &self,
        deck_id: u64,
        entry: &EntryRef,
        categories: &[String],
        quantity: u32,
    ) -> Result<()> {
        let modifications = Modifications {
            quantity: quantity.max(1),
            modifier: &entry.modifier,
            custom_cmc: entry.custom_cmc.clone(),
            companion: entry.companion,
            flipped_default: entry.flipped_default,
            label: entry.label.as_deref().unwrap_or(DEFAULT_LABEL),
        };
        self.modify(
            deck_id,
            Action {
                action: if quantity == 0 { "remove" } else { "modify" },
                cardid: entry.card_id,
                custom_card_id: None,
                categories,
                patch_id: patch_id(),
                modifications,
                deck_relation_id: Some(entry.relation_id),
            },
        )
        .await
    }

    async fn modify(&self, deck_id: u64, action: Action<'_>) -> Result<()> {
        let url = format!("{API}/decks/{deck_id}/modifyCards/v2/");
        let body = ModifyCards { cards: [action] };
        self.send(|c| c.patch(&url).json(&body)).await?;
        Ok(())
    }

    /// Archidekt's id for a Scryfall printing.
    async fn card_id(&self, scryfall_id: &str) -> Result<u64> {
        #[derive(Deserialize)]
        struct Found {
            id: u64,
            uid: String,
        }
        #[derive(Deserialize)]
        struct Page {
            results: Vec<Found>,
        }
        let page: Page = self
            .client
            .get(format!("{API}/cards/v2/"))
            .query(&[("uids", scryfall_id)])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        page.results
            .into_iter()
            .find(|c| c.uid == scryfall_id)
            .map(|c| c.id)
            .ok_or_else(|| "Archidekt doesn't have this printing".into())
    }
}

/// A commander's categories once it stops being one: its others, or failing
/// those, its type's (as Archidekt files new cards), if the deck has that
/// category.
fn demoted(card: &DeckCard, premier: &str, deck: &Deck) -> Vec<String> {
    let rest: Vec<String> = card
        .categories
        .iter()
        .flatten()
        .filter(|c| *c != premier)
        .cloned()
        .collect();
    if !rest.is_empty() {
        return rest;
    }
    let types = card
        .card
        .oracle
        .as_ref()
        .map(|o| o.types.as_slice())
        .unwrap_or_default();
    TYPE_PRECEDENCE
        .iter()
        .find(|t| types.iter().any(|ty| ty == *t))
        .filter(|t| deck.categories.iter().any(|c| c.name == **t))
        .map(|t| vec![t.to_string()])
        .unwrap_or_default()
}

const DEFAULT_LABEL: &str = ",#656565";

#[derive(Serialize)]
struct ModifyCards<'a> {
    cards: [Action<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Action<'a> {
    action: &'static str,
    #[serde(rename = "cardid")]
    cardid: u64,
    custom_card_id: Option<u64>,
    categories: &'a [String],
    patch_id: String,
    modifications: Modifications<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deck_relation_id: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Modifications<'a> {
    quantity: u32,
    modifier: &'a str,
    custom_cmc: Option<serde_json::Value>,
    companion: bool,
    flipped_default: bool,
    label: &'a str,
}

impl Modifications<'static> {
    fn new(quantity: u32) -> Self {
        Modifications {
            quantity,
            modifier: "Normal",
            custom_cmc: None,
            companion: false,
            flipped_default: false,
            label: DEFAULT_LABEL,
        }
    }
}

/// A unique 10-character id for one edit, as Archidekt's site sends.
fn patch_id() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let mut n = nanos
        ^ COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (0..10)
        .map(|_| {
            let c = ALPHABET[(n % 64) as usize] as char;
            n /= 64;
            c
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_deck_body() {
        let body = NewDeck {
            name: "Test",
            deck_format: 3,
            private: true,
            description: "",
        };
        assert_eq!(
            serde_json::to_value(&body).unwrap(),
            serde_json::json!({"name": "Test", "deckFormat": 3, "private": true, "description": ""})
        );
    }

    #[test]
    fn reads_null_card_fields() {
        let card: DeckCard = serde_json::from_str(
            r#"{"id": 1, "quantity": 1, "categories": null, "modifier": null,
                "label": null, "companion": null, "flippedDefault": null,
                "customCmc": null, "deletedAt": null,
                "card": {"id": 2, "uid": "abc", "oracleCard": {"name": "Sol Ring"}}}"#,
        )
        .unwrap();
        assert!(!card.flipped_default && !card.companion);
        assert_eq!(card.modifier, "Normal");
    }

    #[test]
    fn commanders_return_to_their_categories() {
        let deck: Deck = serde_json::from_value(serde_json::json!({
            "name": "Test",
            "categories": [
                {"name": "Commander", "isPremier": true, "includedInDeck": true},
                {"name": "Creature", "isPremier": false, "includedInDeck": true},
                {"name": "Ramp", "isPremier": false, "includedInDeck": true},
            ],
            "cards": [
                {"id": 1, "quantity": 1, "categories": ["Commander"],
                 "card": {"id": 10, "uid": "a", "oracleCard": {"name": "Kykar", "types": ["Creature"]}}},
                {"id": 2, "quantity": 1, "categories": ["Commander", "Ramp"],
                 "card": {"id": 11, "uid": "b", "oracleCard": {"name": "Golos", "types": ["Artifact", "Creature"]}}},
                {"id": 3, "quantity": 1, "categories": ["Commander"],
                 "card": {"id": 12, "uid": "c", "oracleCard": {"name": "Background", "types": ["Enchantment"]}}},
                {"id": 4, "quantity": 1, "categories": ["Commander"], "deletedAt": "2026-01-01",
                 "card": {"id": 13, "uid": "d", "oracleCard": {"name": "Gone", "types": ["Creature"]}}},
            ],
        }))
        .unwrap();
        assert_eq!(deck.commander_category(), "Commander");
        assert_eq!(deck.cards_in_deck().count(), 3);
        let demote = |i: usize| demoted(&deck.cards[i], "Commander", &deck);
        // To its type's category, if the deck has one.
        assert_eq!(demote(0), ["Creature"]);
        // Its other categories, if it has any.
        assert_eq!(demote(1), ["Ramp"]);
        // Otherwise uncategorised.
        assert!(demote(2).is_empty());
    }

    #[test]
    fn finds_deck_cards_by_printing_then_name() {
        let deck: Deck = serde_json::from_value(serde_json::json!({
            "name": "Test",
            "categories": [
                {"name": "Sideboard", "isPremier": false, "includedInDeck": false},
            ],
            "cards": [
                {"id": 1, "quantity": 1, "categories": ["Sideboard"],
                 "card": {"id": 10, "uid": "bolt-a", "oracleCard": {"name": "Lightning Bolt"}}},
                {"id": 2, "quantity": 2, "categories": null,
                 "card": {"id": 11, "uid": "bolt-b", "oracleCard": {"name": "Lightning Bolt"}}},
                {"id": 3, "quantity": 1, "categories": null,
                 "card": {"id": 12, "uid": "fable", "oracleCard": {"name": "Fable of the Mirror-Breaker // Reflection of Kiki-Jiki"}}},
            ],
        }))
        .unwrap();
        // The sideboard copy doesn't count; another printing does by name.
        assert_eq!(deck.find("bolt-a", None).map(|c| c.id), None);
        assert_eq!(
            deck.find("bolt-a", Some("Lightning Bolt")).map(|c| c.id),
            Some(2)
        );
        assert_eq!(deck.find("bolt-b", None).map(|c| c.id), Some(2));
        assert_eq!(
            deck.find("other", Some("Fable of the Mirror-Breaker"))
                .map(|c| c.id),
            Some(3)
        );
        assert_eq!(deck.find("other", Some("Shock")).map(|c| c.id), None);
    }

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
    fn patch_ids_are_unique_and_ten_chars() {
        let a = patch_id();
        let b = patch_id();
        assert_eq!(a.len(), 10);
        assert_ne!(a, b);
    }

    #[test]
    fn modify_cards_body_matches_archidekt() {
        let categories = vec!["Ramp".to_owned()];
        let body = ModifyCards {
            cards: [Action {
                action: "modify",
                cardid: 121621,
                custom_card_id: None,
                categories: &categories,
                patch_id: "abcdefghij".into(),
                modifications: Modifications::new(2),
                deck_relation_id: Some(3787077385),
            }],
        };
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"cards": [{
                "action": "modify",
                "cardid": 121621,
                "customCardId": null,
                "categories": ["Ramp"],
                "patchId": "abcdefghij",
                "modifications": {
                    "quantity": 2,
                    "modifier": "Normal",
                    "customCmc": null,
                    "companion": false,
                    "flippedDefault": false,
                    "label": ",#656565"
                },
                "deckRelationId": 3787077385u64
            }]})
        );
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
            private: false,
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
