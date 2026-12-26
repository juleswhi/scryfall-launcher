//! UK shops the buy list can be checked against, and what they have.

use super::{Card, Result, madhouse, manaleak};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Store {
    Manaleak,
    MagicMadhouse,
}

impl Store {
    pub const ALL: [Store; 2] = [Store::Manaleak, Store::MagicMadhouse];

    pub fn name(self) -> &'static str {
        match self {
            Store::Manaleak => "Manaleak",
            Store::MagicMadhouse => "Magic Madhouse",
        }
    }

    /// The badge on buy-list cards the shop has in stock.
    pub fn badge(self) -> &'static str {
        match self {
            Store::Manaleak => "ML",
            Store::MagicMadhouse => "MM",
        }
    }

    /// The shop's search for a card, for when there's no product to link.
    pub fn search_url(self, name: &str) -> String {
        match self {
            Store::Manaleak => manaleak::search_url(name),
            Store::MagicMadhouse => madhouse::search_url(name),
        }
    }

    pub fn cart_url(self) -> String {
        match self {
            Store::Manaleak => manaleak::cart_url(),
            Store::MagicMadhouse => madhouse::cart_url(),
        }
    }
}

/// A copy of a card a shop can sell.
#[derive(Debug, Clone)]
pub struct Offer {
    /// What makes it other than the plain card, e.g. "Retro Frame"; usually empty.
    pub variant: String,
    pub set: String,
    /// e.g. "Mint/Near Mint"; empty if the shop doesn't say.
    pub condition: String,
    /// In pounds.
    pub price: f64,
    pub url: String,
    pub item: Item,
}

/// What a shop needs to put an offer in a cart.
#[derive(Debug, Clone)]
pub enum Item {
    Manaleak {
        product_id: u64,
        /// The condition option and value.
        option: Option<(u64, u64)>,
    },
    MagicMadhouse {
        sku: String,
    },
}

/// What a shop has of a card.
#[derive(Debug, Clone)]
pub enum Check {
    Offer(Offer),
    /// Listed, but none in stock.
    OutOfStock,
    NotFound,
}

/// Looks cards up in each shop.
pub struct Finder {
    manaleak: manaleak::Shop,
    client: reqwest::Client,
}

impl Finder {
    pub fn new(client: &reqwest::Client) -> Result<Finder> {
        Ok(Finder {
            manaleak: manaleak::Shop::new()?,
            client: client.clone(),
        })
    }

    pub async fn find(&self, store: Store, card: &Card) -> Result<Check> {
        match store {
            Store::Manaleak => self.manaleak.find(card).await,
            Store::MagicMadhouse => madhouse::find(&self.client, card).await,
        }
    }
}

/// Lower case, accents folded: how names are compared (Manaleak writes
/// "Lim-Dul's Vault" and "Delver Of Secrets").
pub fn fold(name: &str) -> String {
    name.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// Whatever a product's name has after the card's name, e.g. "(Retro Frame)
/// - Foil" from "Delver of Secrets (Retro Frame) - Foil", tidied up.
pub fn variant(product: &str, card_names: &[&str]) -> String {
    let folded = fold(product);
    let rest = card_names
        .iter()
        .map(|name| fold(name))
        .filter(|name| folded.starts_with(name.as_str()))
        .map(|name| name.len())
        .max()
        .and_then(|len| product.get(len..))
        .unwrap_or("");
    // "(Retro Frame) - Foil" → ["Retro Frame", "Foil"].
    let mut parts = Vec::new();
    let mut outside = String::new();
    let mut inside: Option<String> = None;
    for c in rest.chars() {
        match (c, &mut inside) {
            ('(' | '[', None) => {
                parts.push(std::mem::take(&mut outside));
                inside = Some(String::new());
            }
            (')' | ']', Some(group)) => {
                parts.push(std::mem::take(group));
                inside = None;
            }
            (c, Some(group)) => group.push(c),
            (c, None) => outside.push(c),
        }
    }
    parts.push(outside);
    parts
        .iter()
        .flat_map(|p| p.split(" - "))
        .map(|p| p.trim().trim_matches('-').trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants() {
        assert_eq!(variant("Delver Of Secrets", &["Delver of Secrets"]), "");
        assert_eq!(
            variant(
                "Delver of Secrets (Retro Frame) - Foil",
                &["Delver of Secrets"]
            ),
            "Retro Frame, Foil"
        );
        assert_eq!(
            variant(
                "Delver of Secrets // Insectile Aberration (Retro Frame)",
                &[
                    "Delver of Secrets",
                    "Delver of Secrets // Insectile Aberration"
                ]
            ),
            "Retro Frame"
        );
        assert_eq!(variant("Lim-Dul's Vault", &["Lim-Dûl's Vault"]), "");
        assert_eq!(
            variant("Command Tower (#350) (foil)", &["Command Tower"]),
            "#350, foil"
        );
    }
}
