//! Every printing of a card, for its card page's Printings section (`P`).

use super::{ApiError, SearchPage};
use crate::{Card, Result, front_face};
use reqwest::{Client, StatusCode};

/// At most this many printings are listed (two pages of Scryfall's search).
const MAX_PRINTINGS: usize = 350;

/// The card's printings, newest first, and whether there are more than were
/// fetched.
pub(super) async fn fetch(client: &Client, card: &Card) -> Result<(Vec<Card>, bool)> {
    let mut request = if card.prints_search_uri.is_empty() {
        client.get(format!("{}/cards/search", crate::BASE)).query(&[
            (
                "q",
                format!("!\"{}\"", front_face(&card.name).replace('"', "")),
            ),
            ("unique", "prints".into()),
            ("order", "released".into()),
        ])
    } else {
        client.get(&card.prints_search_uri)
    };
    let mut printings = Vec::new();
    loop {
        let res = request.send().await?;
        let status = res.status();
        if status == StatusCode::NOT_FOUND {
            break;
        }
        if !status.is_success() {
            let details = match res.json::<ApiError>().await {
                Ok(err) => err.details,
                Err(_) => format!("Scryfall returned {status}"),
            };
            return Err(details.into());
        }
        let page: SearchPage = res.json().await?;
        printings.extend(page.data);
        match page.next_page {
            Some(_) if printings.len() >= MAX_PRINTINGS => return Ok((printings, true)),
            Some(next) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                request = client.get(next);
            }
            None => break,
        }
    }
    Ok((printings, false))
}

/// Every printing on Scryfall's site.
pub(super) fn site_url(card: &Card) -> String {
    let query = match &card.oracle_id {
        Some(id) => format!("oracleid:{id}"),
        None => format!("!\"{}\"", front_face(&card.name).replace('"', "")),
    };
    let mut url = reqwest::Url::parse("https://scryfall.com/search").unwrap();
    url.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("unique", "prints")
        .append_pair("order", "released");
    url.into()
}

/// Under a printing's tile, e.g. "MH3 2024 · £0.40", or "this one" for the
/// printing the page is about.
pub(super) fn caption(printing: &Card, this: &Card) -> String {
    let year = printing.released_at.get(..4).unwrap_or_default();
    let set = printing.set.to_uppercase();
    if printing.id == this.id {
        format!("{set} {year} · this one")
    } else {
        format!("{set} {year} · {}", printing.prices.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(value: serde_json::Value) -> Card {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn captions_and_links() {
        let this = card(
            serde_json::json!({"id": "a", "name": "Sol Ring", "set": "c21",
            "released_at": "2021-04-23", "oracle_id": "6ad8011d"}),
        );
        let other = card(
            serde_json::json!({"id": "b", "name": "Sol Ring", "set": "lea",
            "released_at": "1993-08-05"}),
        );
        assert_eq!(caption(&this, &this), "C21 2021 · this one");
        assert!(caption(&other, &this).starts_with("LEA 1993 · "));
        assert_eq!(
            site_url(&this),
            "https://scryfall.com/search?q=oracleid%3A6ad8011d&unique=prints&order=released"
        );
    }
}
