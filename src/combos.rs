//! Combos from Commander Spellbook (commanderspellbook.com), the community
//! database of Magic combos, via its public API.

use super::{Result, front_face};
use reqwest::Client;
use serde::Deserialize;

const API: &str = "https://backend.commanderspellbook.com/variants/";
/// How many combos to fetch, most popular first.
const LIMIT: usize = 20;

pub struct Combo {
    pub id: String,
    /// Every card in the combo, the searched-for card included.
    pub cards: Vec<String>,
    /// What it does, e.g. "Infinite colorless mana".
    pub produces: Vec<String>,
    /// Things it needs that aren't specific cards, e.g. "a sacrifice outlet".
    pub requires: Vec<String>,
    /// How to do it, one step per line.
    pub steps: String,
    /// Mana needed each time round, e.g. "{1}{B}", if any.
    pub mana: String,
    /// What has to be set up first (cards on the battlefield and so on).
    pub prerequisites: String,
    /// How many decks on EDHREC play it.
    pub popularity: u64,
}

impl Combo {
    pub fn url(&self) -> String {
        format!("https://commanderspellbook.com/combo/{}/", self.id)
    }
}

pub struct Combos {
    pub combos: Vec<Combo>,
    /// There are more than were fetched.
    pub more: bool,
}

fn query(name: &str) -> String {
    format!("card:\"{}\"", front_face(name).replace('"', ""))
}

/// Every combo with the card, on the Commander Spellbook site.
pub fn search_url(name: &str) -> String {
    let mut url = reqwest::Url::parse("https://commanderspellbook.com/search/").unwrap();
    url.query_pairs_mut().append_pair("q", &query(name));
    url.into()
}

/// The most popular combos that use the card.
pub async fn fetch(client: &Client, name: &str) -> Result<Combos> {
    let page: Page = client
        .get(API)
        .query(&[
            ("q", query(name)),
            ("limit", LIMIT.to_string()),
            ("ordering", "-popularity".into()),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(Combos {
        more: page.next.is_some(),
        combos: page.results.into_iter().map(Variant::into_combo).collect(),
    })
}

#[derive(Deserialize)]
struct Page {
    next: Option<String>,
    #[serde(default)]
    results: Vec<Variant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Variant {
    id: String,
    #[serde(default)]
    uses: Vec<Use>,
    #[serde(default)]
    produces: Vec<Produces>,
    #[serde(default)]
    requires: Vec<Requires>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    mana_needed: String,
    #[serde(default)]
    easy_prerequisites: String,
    #[serde(default)]
    notable_prerequisites: String,
    #[serde(default)]
    popularity: Option<u64>,
}

#[derive(Deserialize)]
struct Use {
    card: Named,
}

#[derive(Deserialize)]
struct Produces {
    feature: Named,
}

#[derive(Deserialize)]
struct Requires {
    template: Named,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

impl Variant {
    fn into_combo(self) -> Combo {
        let prerequisites = [self.easy_prerequisites, self.notable_prerequisites]
            .into_iter()
            .filter(|p| !p.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        Combo {
            id: self.id,
            cards: self.uses.into_iter().map(|u| u.card.name).collect(),
            produces: self.produces.into_iter().map(|p| p.feature.name).collect(),
            requires: self.requires.into_iter().map(|r| r.template.name).collect(),
            steps: self.description,
            mana: self.mana_needed,
            prerequisites,
            popularity: self.popularity.unwrap_or(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_variants() {
        let page: Page = serde_json::from_value(serde_json::json!({
            "count": null, "next": "https://example/?offset=20", "previous": null,
            "results": [{
                "id": "1580-2034-4871",
                "uses": [
                    {"card": {"id": 4871, "name": "Pitiless Plunderer"}, "quantity": 1},
                    {"card": {"id": 1580, "name": "Ashnod's Altar"}, "quantity": 1},
                ],
                "produces": [{"feature": {"id": 11, "name": "Infinite colorless mana"}, "quantity": 1}],
                "requires": [{"template": {"id": 1, "name": "A sacrifice outlet"}, "quantity": 1}],
                "description": "Activate Ashnod's Altar.\nRepeat.",
                "manaNeeded": "{1}{B}",
                "easyPrerequisites": "All permanents on the battlefield.",
                "notablePrerequisites": "",
                "popularity": 70300,
            }],
        }))
        .unwrap();
        assert!(page.next.is_some());
        let combo = page.results.into_iter().next().unwrap().into_combo();
        assert_eq!(combo.cards, ["Pitiless Plunderer", "Ashnod's Altar"]);
        assert_eq!(combo.produces, ["Infinite colorless mana"]);
        assert_eq!(combo.requires, ["A sacrifice outlet"]);
        assert_eq!(combo.prerequisites, "All permanents on the battlefield.");
        assert_eq!(combo.popularity, 70300);
        assert_eq!(
            combo.url(),
            "https://commanderspellbook.com/combo/1580-2034-4871/"
        );
    }

    #[test]
    fn queries_by_front_face() {
        assert_eq!(
            query("Fable of the Mirror-Breaker // Reflection of Kiki-Jiki"),
            "card:\"Fable of the Mirror-Breaker\""
        );
        assert!(
            search_url("Ashnod's Altar")
                .starts_with("https://commanderspellbook.com/search/?q=card")
        );
    }
}
