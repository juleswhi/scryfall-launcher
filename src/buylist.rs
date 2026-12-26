//! The buy list: a text file of "Card Name - https://scryfall.com/card/..."
//! lines, added to and removed from with the nsxiv key-handler, and viewable
//! like a search.

use super::{
    BASE, Card, Fetcher, Identifier, Image, Result, build_client, format_total, notify, report,
    scryfall_collection,
};
use reqwest::Client;
use serde::Deserialize;
use std::{
    env,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Just the fields needed for a buy-list entry.
#[derive(Debug, Deserialize)]
struct CardLink {
    name: String,
    scryfall_uri: String,
}

/// $SCRYFALL_BUY_LIST, else $XDG_DATA_HOME/scryfall-launcher/buy-list.txt,
/// falling back to ~/.local/share/scryfall-launcher/buy-list.txt.
fn path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("SCRYFALL_BUY_LIST").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let base = match env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".local/share"),
    };
    Ok(base.join(env!("CARGO_PKG_NAME")).join("buy-list.txt"))
}

/// The Scryfall card id of a viewed image: the viewer is given symlinks whose
/// targets are cached images named "<id>-<face>.jpg".
fn card_id(image: &Path) -> Option<String> {
    let target = std::fs::canonicalize(image).ok()?;
    let stem = target.file_stem()?.to_str()?;
    let (id, _face) = stem.rsplit_once('-')?;
    Some(id.to_owned())
}

/// Card ids of the images nsxiv's key-handler passes on stdin (newline- or
/// NUL-separated), without duplicates.
fn ids_from_stdin() -> Result<Vec<String>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;

    let mut ids = Vec::new();
    for line in input.split(['\n', '\0']).filter(|l| !l.is_empty()) {
        match card_id(Path::new(line)) {
            // Both faces of a double-faced card share an id.
            Some(id) if !ids.contains(&id) => ids.push(id),
            Some(_) => {}
            None => eprintln!("not a scryfall-launcher image: {line}"),
        }
    }
    Ok(ids)
}

/// A card's name and its Scryfall page, without the "?utm_source=api" query.
async fn card_link(client: &Client, id: &str) -> Result<(String, String)> {
    let card: CardLink = client
        .get(format!("{BASE}/cards/{id}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok((card.name, clean_url(&card.scryfall_uri)))
}

/// A Scryfall card page without its "?utm_source=api" query.
pub fn clean_url(scryfall_uri: &str) -> String {
    scryfall_uri
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Append "name - url" to the buy list unless the card is already on it.
/// Returns whether it was added.
pub fn add_card(name: &str, url: &str) -> Result<bool> {
    let list = path()?;
    if let Some(parent) = list.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut contents = std::fs::read_to_string(&list).unwrap_or_default();
    if contents.lines().any(|l| l.ends_with(url)) {
        return Ok(false);
    }
    if !contents.is_empty() && !contents.ends_with('\n') {
        contents.push('\n');
    }
    contents.push_str(&format!("{name} - {url}\n"));
    std::fs::write(&list, &contents)?;
    Ok(true)
}

/// The (set, collector number) in a list line's
/// https://scryfall.com/card/<set>/<number>/<slug> link.
fn printing(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.split_once("scryfall.com/card/")?;
    let mut parts = rest.split('/');
    Some((parts.next()?, parts.next()?))
}

/// nsxiv key-handler mode: append each card's name and link to the list.
pub async fn add() -> Result<()> {
    let ids = ids_from_stdin()?;
    let client = build_client()?;
    for id in ids {
        let (name, url) = card_link(&client, &id).await?;
        if add_card(&name, &url)? {
            notify(&format!("Added {name}"));
        } else {
            notify(&format!("{name} is already on the list"));
        }
    }
    Ok(())
}

/// nsxiv key-handler mode: remove each card from the list.
pub async fn remove() -> Result<()> {
    let ids = ids_from_stdin()?;
    let client = build_client()?;
    for id in ids {
        let (name, url) = card_link(&client, &id).await?;
        if remove_card(&url)? {
            notify(&format!("Removed {name}"));
        } else {
            notify(&format!("{name} isn't on the list"));
        }
    }
    Ok(())
}

/// Remove a card (by its Scryfall page) from the buy list. Returns whether
/// it was there.
pub fn remove_card(url: &str) -> Result<bool> {
    let list = path()?;
    let contents = std::fs::read_to_string(&list).unwrap_or_default();
    let kept: String = contents
        .lines()
        .filter(|l| !l.ends_with(url))
        .map(|l| format!("{l}\n"))
        .collect();
    if kept.lines().count() == contents.lines().count() {
        return Ok(false);
    }
    std::fs::write(&list, kept)?;
    Ok(true)
}

/// Every card on the list, in list order, with current prices.
pub async fn cards(client: &Client) -> Result<Vec<Card>> {
    let list = path()?;
    let contents = std::fs::read_to_string(&list).unwrap_or_default();
    let identifiers: Vec<Identifier> = contents
        .lines()
        .filter_map(printing)
        .map(|(set, collector_number)| Identifier::Printing {
            set,
            collector_number,
        })
        .collect();
    if identifiers.is_empty() {
        return Ok(Vec::new());
    }
    scryfall_collection(client, identifiers).await
}

/// Fetch every card on the list, in list order, with current prices.
pub async fn fetch(client: &Client, cache: &Path) -> Result<Vec<Image>> {
    let list = path()?;
    let contents = std::fs::read_to_string(&list).unwrap_or_default();
    let mut identifiers = Vec::new();
    for line in contents.lines().filter(|l| !l.trim().is_empty()) {
        match printing(line) {
            Some((set, collector_number)) => identifiers.push(Identifier::Printing {
                set,
                collector_number,
            }),
            None => eprintln!("skipping buy-list line without a Scryfall link: {line}"),
        }
    }
    if identifiers.is_empty() {
        report(&format!("the buy list is empty ({})", list.display()));
        return Ok(Vec::new());
    }

    let cards = scryfall_collection(client, identifiers).await?;
    let total: f64 = cards.iter().map(|c| c.prices.value()).sum();
    report(&format!(
        "Buy list: {} card(s), {}",
        cards.len(),
        format_total(total)
    ));

    let mut fetcher = Fetcher::new(client, cache);
    for card in &cards {
        fetcher.add(card, "");
    }
    fetcher.finish().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_printing_from_line() {
        assert_eq!(
            printing("Sol Ring - https://scryfall.com/card/frc/21/sol-ring"),
            Some(("frc", "21"))
        );
        assert_eq!(
            printing("Fire // Ice - https://scryfall.com/card/mh2/290/fire-ice"),
            Some(("mh2", "290"))
        );
        assert_eq!(printing("just a note"), None);
    }
}
