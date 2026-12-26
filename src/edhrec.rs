//! Card recommendations from EDHREC: the cards most often played alongside a
//! card in Commander decks, via the JSON behind its pages
//! (json.edhrec.com/pages/commanders/<slug>.json for commanders,
//! json.edhrec.com/pages/cards/<slug>.json for other cards). It's not a
//! documented API.

use super::{Result, front_face};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};

/// Which of EDHREC's pages the recommendations came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// The card in the 99: what decks that play it also play.
    Card,
    /// The card as commander: what decks it leads play.
    Commander,
}

/// What EDHREC says about a card.
pub struct Recommendations {
    pub kind: Kind,
    /// Decks on EDHREC that play the card (or that it's the commander of).
    pub num_decks: u64,
    /// For a card page, the decks that could play it.
    pub potential_decks: Option<u64>,
    pub sections: Vec<Section>,
}

pub struct Section {
    pub title: String,
    pub cards: Vec<Recommendation>,
}

pub struct Recommendation {
    pub name: String,
    /// A short line for under the card, e.g. "41% · ×4.4" or "44% · +30%".
    pub stat: String,
}

/// EDHREC's slug for a card: the front face's name in lower case, with
/// spaces as hyphens and other punctuation dropped.
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in front_face(name).chars().flat_map(|c| c.to_lowercase()) {
        let c = match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if (c == ' ' || c == '-') && !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

/// The card's page on edhrec.com.
pub fn page_url(name: &str, kind: Kind) -> String {
    let section = match kind {
        Kind::Card => "cards",
        Kind::Commander => "commanders",
    };
    format!("https://edhrec.com/{section}/{}", slug(name))
}

/// Fetch a card's recommendations: from its commander page if it can be a
/// commander (and EDHREC has one), otherwise its card page. None if EDHREC
/// has neither (e.g. cards that aren't legal in Commander).
pub async fn fetch(
    client: &Client,
    name: &str,
    commander: bool,
) -> Result<Option<Recommendations>> {
    if commander && let Some(page) = get::<Page>(client, "commanders", name).await? {
        return Ok(Some(page.into_recommendations(Kind::Commander)));
    }
    Ok(get::<Page>(client, "cards", name)
        .await?
        .map(|page| page.into_recommendations(Kind::Card)))
}

async fn get<T: DeserializeOwned>(client: &Client, section: &str, name: &str) -> Result<Option<T>> {
    let url = format!(
        "https://json.edhrec.com/pages/{section}/{}.json",
        slug(name)
    );
    let res = client.get(url).send().await?;
    // A missing page comes back as 403 (from the storage behind it) or 404.
    if matches!(res.status(), StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) {
        return Ok(None);
    }
    Ok(Some(res.error_for_status()?.json().await?))
}

#[derive(Deserialize)]
struct Page {
    container: Container,
}

#[derive(Deserialize)]
struct Container {
    json_dict: JsonDict,
}

#[derive(Deserialize)]
struct JsonDict {
    #[serde(default)]
    cardlists: Vec<CardList>,
    card: PageCard,
}

#[derive(Deserialize)]
struct PageCard {
    #[serde(default)]
    num_decks: u64,
    #[serde(default)]
    potential_decks: Option<u64>,
}

#[derive(Deserialize)]
struct CardList {
    #[serde(default)]
    tag: String,
    /// EDHREC's name for the list, e.g. "High Lift Cards".
    #[serde(default)]
    header: String,
    #[serde(default)]
    cardviews: Vec<CardView>,
}

#[derive(Clone, Deserialize)]
struct CardView {
    name: String,
    #[serde(default)]
    num_decks: u64,
    #[serde(default)]
    potential_decks: u64,
    /// How many times likelier decks with the card are to play this one.
    #[serde(default)]
    lift: Option<f64>,
    /// Commander pages: the share of the commander's decks that play this
    /// card, minus the share of other decks of its colours that do.
    #[serde(default)]
    synergy: Option<f64>,
}

impl CardView {
    /// The share of decks that could play this card that do.
    fn inclusion(&self) -> f64 {
        if self.potential_decks == 0 {
            0.0
        } else {
            self.num_decks as f64 / self.potential_decks as f64
        }
    }

    fn stat(&self, kind: Kind) -> String {
        let percent = percent(self.inclusion());
        match (kind, self.synergy, self.lift) {
            (Kind::Commander, Some(synergy), _) => {
                format!("{percent} · {:+.0}%", synergy * 100.0)
            }
            (_, _, Some(lift)) => format!("{percent} · ×{lift:.1}"),
            _ => percent,
        }
    }
}

/// Lists that are about other things than what's played with the card.
const SKIPPED: &[&str] = &[
    "newcommanders",
    "topcommanders",
    "newcards",
    "topcards",
    "highliftcards",
];
/// How many cards "High Synergy Cards" shows (commander pages).
const HIGH_SYNERGY: usize = 10;
/// How many cards "Also played with" shows.
const ALSO_PLAYED: usize = 24;
/// How many commanders "Top Commanders" shows (card pages).
const TOP_COMMANDERS: usize = 12;

impl Page {
    fn into_recommendations(self, kind: Kind) -> Recommendations {
        let dict = self.container.json_dict;
        let list = |tag: &str| {
            dict.cardlists
                .iter()
                .find(|l| l.tag == tag)
                .map(|l| (l.header.clone(), l.cardviews.clone()))
                .unwrap_or_default()
        };
        // Every card in the lists by card type, once each.
        let mut by_type: Vec<CardView> = Vec::new();
        for card in dict
            .cardlists
            .iter()
            .filter(|l| !SKIPPED.contains(&l.tag.as_str()))
            .flat_map(|l| &l.cardviews)
        {
            if !by_type.iter().any(|c| c.name == card.name) {
                by_type.push(card.clone());
            }
        }

        let mut sections = Vec::new();
        let mut shown: Vec<String> = Vec::new();
        // A section of the cards not already in one, at most `limit` of them.
        let mut add = |title: String,
                       cards: Vec<CardView>,
                       limit: usize,
                       stat: &dyn Fn(&CardView) -> String| {
            let cards: Vec<Recommendation> = cards
                .iter()
                .filter(|c| !shown.contains(&c.name))
                .take(limit)
                .map(|c| Recommendation {
                    name: c.name.clone(),
                    stat: stat(c),
                })
                .collect();
            shown.extend(cards.iter().map(|c| c.name.clone()));
            if !cards.is_empty() {
                sections.push(Section { title, cards });
            }
        };
        let stat = |c: &CardView| c.stat(kind);
        let titled = |(header, cards): (String, Vec<CardView>), fallback: &str| {
            let title = if header.is_empty() {
                fallback.to_owned()
            } else {
                header
            };
            (title, cards)
        };

        if kind == Kind::Commander {
            // EDHREC's commander pages show these, worked out from synergy.
            let mut synergy: Vec<CardView> = by_type
                .iter()
                .filter(|c| c.synergy.is_some_and(|s| s > 0.0))
                .cloned()
                .collect();
            synergy.sort_by(|a, b| {
                b.synergy
                    .unwrap_or(0.0)
                    .total_cmp(&a.synergy.unwrap_or(0.0))
            });
            add("High Synergy Cards".into(), synergy, HIGH_SYNERGY, &stat);
        }
        let (title, cards) = titled(list("topcards"), "Top Cards");
        add(title, cards, usize::MAX, &stat);
        let (title, cards) = titled(list("highliftcards"), "High Lift Cards");
        add(title, cards, usize::MAX, &stat);
        // The rest, most played first.
        let mut also = by_type;
        also.sort_by(|a, b| b.inclusion().total_cmp(&a.inclusion()));
        add("Also played with".into(), also, ALSO_PLAYED, &stat);
        if kind == Kind::Card {
            let (title, commanders) = titled(list("topcommanders"), "Top Commanders");
            add(title, commanders, TOP_COMMANDERS, &|c| {
                format!("{} decks", thousands(c.num_decks))
            });
        }
        Recommendations {
            kind,
            num_decks: dict.card.num_decks,
            potential_decks: dict.card.potential_decks.filter(|&n| n > 0),
            sections,
        }
    }
}

/// A share as a percentage: whole numbers, except below 1% ("0.4%", "<0.1%").
pub fn percent(share: f64) -> String {
    let p = share * 100.0;
    if p >= 0.95 || p == 0.0 {
        format!("{p:.0}%")
    } else if p >= 0.1 {
        format!("{p:.1}%")
    } else {
        "<0.1%".into()
    }
}

/// 12345 -> "12,345".
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug("Sol Ring"), "sol-ring");
        assert_eq!(slug("Ashnod's Altar"), "ashnods-altar");
        assert_eq!(slug("Atraxa, Praetors' Voice"), "atraxa-praetors-voice");
        assert_eq!(
            slug("Fable of the Mirror-Breaker // Reflection of Kiki-Jiki"),
            "fable-of-the-mirror-breaker"
        );
        assert_eq!(slug("Lim-Dûl's Vault"), "lim-duls-vault");
        assert_eq!(slug("Borrowing 100,000 Arrows"), "borrowing-100000-arrows");
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(0.9), "90%");
        assert_eq!(percent(0.06), "6%");
        assert_eq!(percent(0.004), "0.4%");
        assert_eq!(percent(0.0004), "<0.1%");
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.00996), "1%");
    }

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(5), "5");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(607208), "607,208");
    }

    fn page(lists: serde_json::Value, card: serde_json::Value) -> Page {
        serde_json::from_value(serde_json::json!({
            "container": {"json_dict": {"card": card, "cardlists": lists}},
        }))
        .unwrap()
    }

    #[test]
    fn card_page_sections() {
        let page = page(
            serde_json::json!([
                {"tag": "topcommanders", "header": "Top Commanders", "cardviews": [
                    {"name": "Teysa Karlov", "num_decks": 15493, "potential_decks": 22658},
                ]},
                {"tag": "highliftcards", "header": "High Lift Cards", "cardviews": [
                    {"name": "A", "num_decks": 1, "potential_decks": 10, "lift": 13.86},
                ]},
                {"tag": "topcards", "header": "Top Cards", "cardviews": [
                    {"name": "B", "num_decks": 5, "potential_decks": 10, "lift": 1.08},
                ]},
                {"tag": "creatures", "header": "Creatures", "cardviews": [
                    {"name": "A", "num_decks": 1, "potential_decks": 10, "lift": 13.86},
                    {"name": "C", "num_decks": 2, "potential_decks": 10, "lift": 2.0},
                    {"name": "D", "num_decks": 9, "potential_decks": 10, "lift": 1.0},
                ]},
                {"tag": "lands", "header": "Lands", "cardviews": [
                    {"name": "C", "num_decks": 2, "potential_decks": 10, "lift": 2.0},
                ]},
            ]),
            serde_json::json!({"num_decks": 10, "potential_decks": 20}),
        );
        let recs = page.into_recommendations(Kind::Card);
        let titles: Vec<_> = recs.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Top Cards",
                "High Lift Cards",
                "Also played with",
                "Top Commanders"
            ]
        );
        assert_eq!(recs.sections[1].cards[0].stat, "10% · ×13.9");
        // A and B are already shown, C only once; the rest most played first.
        let also: Vec<_> = recs.sections[2]
            .cards
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(also, ["D", "C"]);
        assert_eq!(recs.sections[3].cards[0].stat, "15,493 decks");
        assert_eq!(recs.potential_decks, Some(20));
    }

    #[test]
    fn commander_page_sections() {
        let page = page(
            serde_json::json!([
                {"tag": "topcards", "header": "Top Cards", "cardviews": [
                    {"name": "Sol Ring", "num_decks": 14000, "potential_decks": 14927, "synergy": 0.001},
                ]},
                {"tag": "creatures", "header": "Creatures", "cardviews": [
                    {"name": "Storm-Kiln Artist", "num_decks": 6588, "potential_decks": 14927, "synergy": 0.30, "lift": 3.1},
                    {"name": "Low", "num_decks": 7000, "potential_decks": 14927, "synergy": 0.01},
                ]},
            ]),
            serde_json::json!({"num_decks": 14927, "potential_decks": null}),
        );
        let recs = page.into_recommendations(Kind::Commander);
        let titles: Vec<_> = recs.sections.iter().map(|s| s.title.as_str()).collect();
        // No "Top Commanders" for a commander.
        assert_eq!(titles, ["High Synergy Cards", "Top Cards"]);
        assert_eq!(recs.sections[0].cards[0].name, "Storm-Kiln Artist");
        assert_eq!(recs.sections[0].cards[0].stat, "44% · +30%");
        assert_eq!(recs.potential_decks, None);
    }

    #[test]
    fn page_urls() {
        assert_eq!(
            page_url("Sol Ring", Kind::Card),
            "https://edhrec.com/cards/sol-ring"
        );
        assert_eq!(
            page_url("Kykar, Wind's Fury", Kind::Commander),
            "https://edhrec.com/commanders/kykar-winds-fury"
        );
    }
}
