//! Magic Madhouse (magicmadhouse.co.uk), a UK shop: finding cards in stock
//! there, and links that add them to the cart.
//!
//! The shop runs on BigCommerce, with its search from Klevu, whose JSON API
//! the site's own search box calls with the shop's public key. Each product
//! is a printing ("Sol Ring | Commander Masters"), listed with its Near Mint
//! variant's SKU. BigCommerce adds a SKU to the cart of whoever opens
//! `cart.php?action=add&sku=...`, so the cart is filled from the user's own
//! browser: no login needed.

use super::{
    Card, Result,
    shops::{Check, Item, Offer, fold, variant},
};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;

const SHOP: &str = "https://magicmadhouse.co.uk";
const SEARCH: &str = "https://eucs25.ksearchnet.com/cs/v2/search";
/// The shop's public search key (it's in every page of the site).
const KEY: &str = "klevu-161710301480613427";

pub fn search_url(name: &str) -> String {
    let query: String = super::front_face(name)
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".to_owned(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("{SHOP}/search.php?search_query={query}")
}

pub fn cart_url() -> String {
    format!("{SHOP}/cart.php")
}

/// Opening this in a browser adds `copies` to that browser's cart.
pub fn add_url(sku: &str, copies: u32) -> String {
    let sku: String = sku
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("{SHOP}/cart.php?action=add&sku={sku}&qty={}", copies.max(1))
}

#[derive(Debug, Deserialize)]
struct Reply {
    #[serde(rename = "queryResults")]
    query_results: Vec<QueryResult>,
}

#[derive(Debug, Deserialize)]
struct QueryResult {
    #[serde(default)]
    records: Vec<Record>,
}

/// A product, as Klevu has it (every field a string).
#[derive(Debug, Clone, Default, Deserialize)]
struct Record {
    /// "Card Name (Variant) | Set Name".
    name: String,
    #[serde(default)]
    sku: String,
    #[serde(default, rename = "inStock")]
    in_stock: String,
    #[serde(default, rename = "salePrice")]
    sale_price: String,
    #[serde(default)]
    condition: Option<String>,
    #[serde(default)]
    language: Option<String>,
    /// e.g. "Singles (English)", "Foils (English)", "Variants - Foil (English)".
    #[serde(default)]
    single_cards: Option<String>,
    #[serde(default)]
    url: String,
}

impl Record {
    fn card_part(&self) -> &str {
        self.name.split(" | ").next().unwrap_or(&self.name)
    }

    fn set(&self) -> &str {
        self.name.split(" | ").nth(1).unwrap_or("")
    }

    fn in_stock(&self) -> bool {
        self.in_stock == "yes"
    }

    fn price(&self) -> f64 {
        self.sale_price.parse().unwrap_or(f64::MAX)
    }

    fn is_foil(&self) -> bool {
        self.name.to_lowercase().contains("foil")
            || self
                .single_cards
                .as_deref()
                .is_some_and(|s| s.contains("Foil"))
    }

    /// A variant printing, e.g. "(Retro Frame)" (a collector number alone,
    /// "(#212)", doesn't count).
    fn is_variant(&self) -> bool {
        self.single_cards
            .as_deref()
            .is_some_and(|s| s.contains("Variant"))
            || base(self.card_part()).1
    }
}

/// A product's card name, folded, and whether it had anything but collector
/// numbers in brackets: "Sol Ring (#212)" is ("sol ring", false).
fn base(card_part: &str) -> (String, bool) {
    let mut name = String::new();
    let mut extra = false;
    let mut depth = 0;
    let mut group = String::new();
    for c in card_part.chars() {
        match c {
            '(' | '[' => {
                depth += 1;
                group.clear();
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                if !group.trim_start().starts_with('#') {
                    extra = true;
                }
            }
            c if depth > 0 => group.push(c),
            c => name.push(c),
        }
    }
    (fold(name.trim()), extra)
}

/// The best copy in stock: the card's own printing if it's in stock,
/// otherwise the cheapest; non-foil, plain-frame copies first.
fn pick<'a>(card: &Card, records: &'a [Record]) -> Option<Vec<&'a Record>> {
    let names = [fold(&card.name), fold(card.front_name())];
    let set = fold(&card.set_name);
    let mut found: Vec<&Record> = records
        .iter()
        .filter(|r| r.language.as_deref().is_none_or(|l| l == "English"))
        .filter(|r| names.contains(&base(r.card_part()).0))
        .collect();
    if found.is_empty() {
        return None;
    }
    found.sort_by(|a, b| {
        let key = |r: &Record| {
            (
                !r.in_stock(),
                r.is_foil(),
                r.is_variant(),
                fold(r.set()) != set,
            )
        };
        key(a).cmp(&key(b)).then(a.price().total_cmp(&b.price()))
    });
    Some(found)
}

pub async fn find(client: &Client, card: &Card) -> Result<Check> {
    let body = json!({
        "context": {"apiKeys": [KEY]},
        "recordQueries": [{
            "id": "productSearch",
            "typeOfRequest": "SEARCH",
            "settings": {
                "query": {"term": super::front_face(&card.name)},
                "typeOfRecords": ["KLEVU_PRODUCT"],
                "limit": 100,
            },
        }],
    });
    let reply: Reply = client
        .post(SEARCH)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let records: Vec<Record> = reply
        .query_results
        .into_iter()
        .flat_map(|q| q.records)
        .collect();
    Ok(check(card, &records))
}

fn check(card: &Card, records: &[Record]) -> Check {
    let Some(found) = pick(card, records) else {
        return Check::NotFound;
    };
    match found.first() {
        Some(best) if best.in_stock() && !best.sku.is_empty() => Check::Offer(Offer {
            variant: variant(best.card_part(), &[&card.name, card.front_name()]),
            set: best.set().to_owned(),
            condition: best.condition.clone().unwrap_or_default(),
            price: best.price(),
            url: best.url.clone(),
            item: Item::MagicMadhouse {
                sku: best.sku.clone(),
            },
        }),
        _ => Check::OutOfStock,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, sku: &str, in_stock: bool, price: &str, kind: &str) -> Record {
        Record {
            name: name.into(),
            sku: sku.into(),
            in_stock: if in_stock { "yes" } else { "no" }.into(),
            sale_price: price.into(),
            condition: Some("Mint / Near Mint".into()),
            language: Some("English".into()),
            single_cards: Some(kind.into()),
            url: format!("https://magicmadhouse.co.uk/{sku}"),
        }
    }

    fn card(name: &str, set: &str) -> Card {
        serde_json::from_value(json!({"id": "x", "name": name, "set_name": set})).unwrap()
    }

    #[test]
    fn picks_plain_copies_of_the_card() {
        let delver = card("Delver of Secrets // Insectile Aberration", "Innistrad");
        let records = [
            record(
                "Delver of Secrets // Insectile Aberration (Retro Frame) | Innistrad Remastered",
                "A",
                true,
                "1.99",
                "Variants - Non-foil (English)",
            ),
            record(
                "Delver of Secrets // Insectile Aberration (foil) | Innistrad: Double Feature",
                "B",
                true,
                "6.99",
                "Foils (English)",
            ),
            record(
                "Delver of Secrets Art Card | Innistrad: Midnight Hunt",
                "C",
                true,
                "0.4",
                "Art Series",
            ),
            record(
                "Delver of Secrets // Insectile Aberration | Innistrad: Midnight Hunt",
                "D",
                true,
                "0.5",
                "Singles (English)",
            ),
            record(
                "Delver of Secrets // Insectile Aberration | Innistrad Remastered",
                "E",
                true,
                "0.4",
                "Singles (English)",
            ),
            record(
                "Delver of Secrets // Insectile Aberration | Innistrad",
                "F",
                false,
                "0.3",
                "Singles (English)",
            ),
        ];
        let Check::Offer(offer) = check(&delver, &records) else {
            panic!("no offer");
        };
        assert_eq!(offer.set, "Innistrad Remastered");
        assert_eq!(offer.variant, "");
        assert!(matches!(offer.item, Item::MagicMadhouse { ref sku } if sku == "E"));
    }

    #[test]
    fn collector_numbers_are_plain() {
        assert_eq!(base("Sol Ring (#212)"), ("sol ring".into(), false));
        assert_eq!(base("Sol Ring (Human)"), ("sol ring".into(), true));
        let ring = card("Sol Ring", "Commander Masters");
        let records = [record(
            "Sol Ring (#212) | Marvel Super Heroes Commander",
            "M",
            true,
            "3.49",
            "Singles (English)",
        )];
        assert!(matches!(check(&ring, &records), Check::Offer(_)));
    }

    #[test]
    fn out_of_stock_and_missing() {
        let fable = card(
            "Fable of the Mirror-Breaker // Reflection of Kiki-Jiki",
            "Kamigawa: Neon Dynasty",
        );
        let records = [record(
            "Fable of the Mirror-Breaker // Reflection of Kiki-Jiki | Kamigawa: Neon Dynasty",
            "F",
            false,
            "8.49",
            "Singles (English)",
        )];
        assert!(matches!(check(&fable, &records), Check::OutOfStock));
        assert!(matches!(
            check(&card("Sol Ring", ""), &records),
            Check::NotFound
        ));
    }

    #[test]
    fn urls() {
        assert_eq!(
            add_url("EC19-3237C", 1),
            "https://magicmadhouse.co.uk/cart.php?action=add&sku=EC19-3237C&qty=1"
        );
        assert_eq!(
            add_url("EC19-3237C", 4),
            "https://magicmadhouse.co.uk/cart.php?action=add&sku=EC19-3237C&qty=4"
        );
        assert_eq!(
            search_url("Lim-Dûl's Vault"),
            "https://magicmadhouse.co.uk/search.php?search_query=Lim-D%C3%BBl%27s+Vault"
        );
    }
}
