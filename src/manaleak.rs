//! Manaleak (manaleak.com), a UK shop: finding the buy list's cards in stock
//! there, and adding them to the cart of the user's Manaleak account.
//!
//! The shop is an OpenCart 1.5 site with no API, so this reads its HTML
//! pages. Each single is a product per printing ("Sol Ring" in Commander
//! 2019), with a required "Card Condition" option whose values have their
//! own prices and stock.
//!
//! A cart lives in a session cookie, so the app can't fill the one in the
//! user's browser. Logged in, though, OpenCart saves the session's cart to
//! the account on every request and merges it into the session at login. So
//! the app logs in, adds the cards, and they appear in the browser once the
//! user logs in there (having logged out first: a logged-in browser would
//! save its own cart over them).

use super::{
    Card, Result,
    shops::{Check, Item, Offer, fold, variant},
};
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use std::{sync::LazyLock, time::Duration};

const SHOP: &str = "https://www.manaleak.com";

/// A product in Manaleak's search results.
#[derive(Debug, Clone, PartialEq)]
struct Product {
    id: u64,
    name: String,
    set: String,
    /// The listed price (its best condition's), in pounds.
    price: f64,
    in_stock: bool,
}

/// One of a product's conditions.
#[derive(Debug, Clone, PartialEq)]
struct Condition {
    /// The option and the value to send for it.
    option: u64,
    value: u64,
    label: String,
    price: f64,
    /// How many are in stock.
    stock: u32,
}

pub fn product_url(id: u64) -> String {
    format!("{SHOP}/index.php?route=product/product&product_id={id}")
}

pub fn search_url(name: &str) -> String {
    let query: String = url_encode(&fold(super::front_face(name)));
    format!("{SHOP}/index.php?route=product/search&search={query}&limit=100")
}

pub fn cart_url() -> String {
    format!("{SHOP}/index.php?route=checkout/cart")
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A session with the shop: its own cookies, so its cart is its own.
pub struct Shop {
    client: Client,
}

impl Shop {
    pub fn new() -> Result<Shop> {
        let client = Client::builder()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .cookie_store(true)
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Shop { client })
    }

    /// A page, tried up to three times: the shop is slow and now and then
    /// drops a connection.
    async fn page(&self, url: &str) -> Result<String> {
        let mut tries = 0;
        loop {
            tries += 1;
            let res = async {
                self.client
                    .get(url)
                    .send()
                    .await?
                    .error_for_status()?
                    .text()
                    .await
            }
            .await;
            match res {
                Ok(page) => return Ok(page),
                Err(e)
                    if tries < 3
                        && (e.is_connect()
                            || e.is_timeout()
                            || e.is_request()
                            || e.is_body()
                            || e.status().is_some_and(|s| {
                                s.is_server_error() && s != reqwest::StatusCode::SERVICE_UNAVAILABLE
                            })) =>
                {
                    tokio::time::sleep(Duration::from_millis(500 * tries)).await;
                }
                Err(e) if e.is_timeout() => return Err("Manaleak took too long to answer".into()),
                Err(e) if e.status() == Some(reqwest::StatusCode::SERVICE_UNAVAILABLE) => {
                    return Err("Manaleak is turning the app away (503)".into());
                }
                Err(e) if e.status().is_some() => {
                    return Err(format!("Manaleak returned {}", e.status().unwrap()).into());
                }
                Err(_) => return Err("couldn't reach Manaleak".into()),
            }
        }
    }

    /// The best copy of a card in stock: its own printing if Manaleak has
    /// that in stock, otherwise the cheapest; non-foil, plain-frame copies
    /// first; and of those, the best condition in stock.
    pub async fn find(&self, card: &Card) -> Result<Check> {
        let products = parse_search(&self.page(&search_url(&card.name)).await?);
        let candidates = candidates(card.front_name(), &card.set_name, &products);
        if candidates.is_empty() {
            return Ok(Check::NotFound);
        }
        // The listing only says whether some condition is in stock: try the
        // likeliest few products' pages.
        for product in candidates.iter().filter(|p| p.in_stock).take(3) {
            let html = self.page(&product_url(product.id)).await?;
            let conditions = parse_conditions(&html);
            if conditions.is_empty() {
                // Nothing to choose: the listing's stock and price stand.
                return Ok(Check::Offer(offer(card, product, None)));
            }
            if let Some(condition) = best_condition(&conditions) {
                return Ok(Check::Offer(offer(card, product, Some(condition))));
            }
        }
        Ok(Check::OutOfStock)
    }

    /// Log in to the user's account.
    pub async fn log_in(&self, email: &str, password: &str) -> Result<()> {
        // A session first, as a browser would have.
        self.page(&format!("{SHOP}/index.php?route=account/login"))
            .await?;
        let html = self
            .client
            .post(format!("{SHOP}/index.php?route=account/login"))
            .form(&[("email", email), ("password", password)])
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        if let Some(warning) = warning(&html) {
            return Err(warning.into());
        }
        let account = self
            .page(&format!("{SHOP}/index.php?route=account/account"))
            .await?;
        if is_guest(&account) {
            return Err("Manaleak didn't log in (check the email and password)".into());
        }
        Ok(())
    }

    /// Add copies of the card `name` to this session's cart.
    pub async fn add(&self, name: &str, offer: &Offer, copies: u32) -> Result<()> {
        let Item::Manaleak { product_id, option } = &offer.item else {
            return Err("not a Manaleak product".into());
        };
        let mut form = vec![
            ("product_id".to_owned(), product_id.to_string()),
            ("quantity".to_owned(), copies.max(1).to_string()),
        ];
        if let Some((option, value)) = option {
            form.push((format!("option[{option}]"), value.to_string()));
        }
        let reply: CartReply = self
            .client
            .post(format!("{SHOP}/index.php?route=checkout/cart/add"))
            .header("X-Requested-With", "XMLHttpRequest")
            .form(&form)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if reply.success.is_some() {
            return Ok(());
        }
        let why = match reply.error {
            Some(serde_json::Value::Object(errors)) => errors
                .values()
                .filter_map(|v| v.as_str().map(strip_tags))
                .collect::<Vec<_>>()
                .join("; "),
            Some(serde_json::Value::String(e)) => strip_tags(&e),
            _ => "no reason given".to_owned(),
        };
        Err(format!("Manaleak wouldn't add {name}: {why}").into())
    }

    /// One more request after the last add, so the account saves the cart
    /// (OpenCart saves it at the start of each request). Returns the cart's
    /// summary, e.g. "3 item(s) - £4.80".
    pub async fn save(&self) -> Result<String> {
        let html = self.page(&cart_url()).await?;
        static TOTAL: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"id="cart-total"[^>]*>([^<]*)<"#).unwrap());
        Ok(TOTAL
            .captures(&html)
            .map(|c| decode(c[1].trim()))
            .unwrap_or_default())
    }
}

/// The offer of a product, in a condition (if it has them).
fn offer(card: &Card, product: &Product, condition: Option<&Condition>) -> Offer {
    Offer {
        variant: variant(&product.name, &[card.front_name()]),
        set: product.set.clone(),
        condition: condition.map(|c| c.label.clone()).unwrap_or_default(),
        price: condition.map_or(product.price, |c| c.price),
        url: product_url(product.id),
        item: Item::Manaleak {
            product_id: product.id,
            option: condition.map(|c| (c.option, c.value)),
        },
    }
}

#[derive(Deserialize)]
struct CartReply {
    success: Option<String>,
    error: Option<serde_json::Value>,
}

/// A product's card name: without " - Foil" and the like, or "(Showcase)".
fn base_name(product: &str) -> String {
    static EXTRAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\([^)]*\)").unwrap());
    let name = product.split(" - ").next().unwrap_or(product);
    fold(EXTRAS.replace_all(name, "").trim())
}

fn is_foil(product: &str) -> bool {
    product.to_lowercase().contains("foil")
}

/// Whether the product is a variant printing: "(Showcase)", "(Retro Frame)".
fn is_variant(product: &str) -> bool {
    product.split(" - ").next().unwrap_or(product).contains('(')
}

/// The products that are this card, most wanted first: in stock; non-foil;
/// plain frame; the card's own set; cheapest.
fn candidates<'a>(name: &str, set: &str, products: &'a [Product]) -> Vec<&'a Product> {
    let name = fold(name);
    let set = fold(set);
    let mut found: Vec<&Product> = products
        .iter()
        .filter(|p| base_name(&p.name) == name)
        .collect();
    found.sort_by(|a, b| {
        let key = |p: &Product| {
            (
                !p.in_stock,
                is_foil(&p.name),
                is_variant(&p.name),
                fold(&p.set) != set,
            )
        };
        key(a).cmp(&key(b)).then(a.price.total_cmp(&b.price))
    });
    found
}

/// The best condition in stock (the page lists them best first).
fn best_condition(conditions: &[Condition]) -> Option<&Condition> {
    conditions.iter().find(|c| c.stock > 0)
}

fn decode(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn strip_tags(s: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").unwrap());
    decode(TAG.replace_all(s, "").trim())
}

/// "£1,335.87" in pounds.
fn price(s: &str) -> Option<f64> {
    let digits: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    digits.parse().ok()
}

/// The products on a search page. (Its tags break lines anywhere, e.g.
/// "<div\nclass=", hence the \s+.)
fn parse_search(html: &str) -> Vec<Product> {
    static ITEM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<div\s+class="product-(?:list|grid)-item([^"]*)""#).unwrap()
    });
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"addToCart\('(\d+)'").unwrap());
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"<div\s+class="name">\s*<a\s[^>]*>([^<]*)</a>"#).unwrap());
    static SET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<div\s+class="description">\s*<p>\s*<a\s[^>]*>([^<]*)</a>"#).unwrap()
    });
    static PRICE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)<div\s+class="price">(.*?)</div>"#).unwrap());
    let starts: Vec<_> = ITEM.captures_iter(html).collect();
    let mut products = Vec::new();
    for (i, item) in starts.iter().enumerate() {
        let start = item.get(0).unwrap().start();
        let end = starts
            .get(i + 1)
            .map_or(html.len(), |next| next.get(0).unwrap().start());
        let block = &html[start..end];
        let Some(id) = ID.captures(block).and_then(|c| c[1].parse().ok()) else {
            continue;
        };
        let Some(name) = NAME.captures(block).map(|c| decode(c[1].trim())) else {
            continue;
        };
        // A sale shows the old price struck out, then the new one.
        let price = PRICE
            .captures(block)
            .and_then(|c| {
                let text = strip_tags(&c[1]);
                text.split_whitespace().rev().find_map(price)
            })
            .unwrap_or(0.0);
        products.push(Product {
            id,
            name,
            set: SET
                .captures(block)
                .map(|c| decode(c[1].trim()))
                .unwrap_or_default(),
            price,
            in_stock: !item[1].contains("outofstock"),
        });
    }
    products
}

/// The conditions on a product page, as listed (best first).
fn parse_conditions(html: &str) -> Vec<Condition> {
    static SELECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)<select\s+name="option\[(\d+)\]">(.*?)</select>"#).unwrap()
    });
    static OPTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)<option\s+value="(\d+)"[^>]*>([^<]*)"#).unwrap());
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)^\s*(.*?)\s*\(\s*([^)]*)\)\s*(?:-\s*(.*?))?\s*$").unwrap()
    });
    static QTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Qty:\s*(\d+)").unwrap());
    let Some(select) = SELECT.captures(html) else {
        return Vec::new();
    };
    let option: u64 = select[1].parse().unwrap_or(0);
    OPTION
        .captures_iter(&select[2])
        .filter_map(|o| {
            let value = o[1].parse().ok()?;
            let text = decode(&o[2]);
            let label = LABEL.captures(&text)?;
            let stock = label
                .get(3)
                .and_then(|s| QTY.captures(s.as_str()))
                .and_then(|q| q[1].parse().ok())
                .unwrap_or(0);
            Some(Condition {
                option,
                value,
                label: label[1].to_owned(),
                price: price(&label[2]).unwrap_or(0.0),
                stock,
            })
        })
        .collect()
}

fn is_guest(html: &str) -> bool {
    // The <html> element's classes say "is-guest" until logged in.
    html.find("<head")
        .is_none_or(|head| html[..head].contains("is-guest"))
}

/// A page's warning, e.g. a failed login's.
fn warning(html: &str) -> Option<String> {
    static WARNING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)class="warning"[^>]*>(.*?)<"#).unwrap());
    WARNING
        .captures(html)
        .map(|c| {
            strip_tags(&c[1])
                .trim_start_matches("Warning:")
                .trim()
                .to_owned()
        })
        .filter(|w| !w.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = r#"<div class="main-products product-list"><div
class="product-list-item outofstock"><div class="image "> <a href="x"><img/></a></div><div
class="caption"><div
class="name"> <a href="https://www.manaleak.com/index.php?route=product/product&amp;product_id=93148">Fable of the Mirror-Breaker</a></div><div
class="description"><p><a href="https://www.manaleak.com/neon">Kamigawa: Neon Dynasty</a></p> ..</div><div
class="price"> £5.10</div></div><div class="cart outofstock"> <a onclick="addToCart('93148');">Add</a></div></div><div
class="product-list-item xs-100"><div class="caption"><div
class="name"> <a href="y">Delver Of Secrets</a></div><div
class="description"><p><a href="z">Innistrad</a></p></div><div
class="price"> <span class="price-old">£0.20</span> <span class="price-new">£0.15</span></div></div><a onclick="addToCart('7115');">Add</a></div><div
class="product-list-item"><div class="caption"><div
class="name"> <a href="y">Sir Bedivere&#039;s Scales - Ashnod&#039;s Altar</a></div><div
class="description"><p><a href="z">Secret Lair</a></p></div><div
class="price"> £1,335.87</div></div><a onclick="addToCart('169211');">Add</a></div>"#;

    #[test]
    fn parses_search_results() {
        let products = parse_search(SEARCH);
        assert_eq!(
            products,
            [
                Product {
                    id: 93148,
                    name: "Fable of the Mirror-Breaker".into(),
                    set: "Kamigawa: Neon Dynasty".into(),
                    price: 5.10,
                    in_stock: false,
                },
                Product {
                    id: 7115,
                    name: "Delver Of Secrets".into(),
                    set: "Innistrad".into(),
                    price: 0.15,
                    in_stock: true,
                },
                Product {
                    id: 169211,
                    name: "Sir Bedivere's Scales - Ashnod's Altar".into(),
                    set: "Secret Lair".into(),
                    price: 1335.87,
                    in_stock: true,
                },
            ]
        );
    }

    #[test]
    fn parses_conditions() {
        let html = r#"<select name="option[67038]"><option value=""> --- Please Select ---</option><option value="332823" data-image="x">Mint/Near Mint                        (£3.32)
- Qty:2</option><option value="332825" data-image="x">Light Play                        (£2.99)
- Out of Stock</option> </select>"#;
        assert_eq!(
            parse_conditions(html),
            [
                Condition {
                    option: 67038,
                    value: 332823,
                    label: "Mint/Near Mint".into(),
                    price: 3.32,
                    stock: 2,
                },
                Condition {
                    option: 67038,
                    value: 332825,
                    label: "Light Play".into(),
                    price: 2.99,
                    stock: 0,
                },
            ]
        );
    }

    fn product(id: u64, name: &str, set: &str, price: f64, in_stock: bool) -> Product {
        Product {
            id,
            name: name.into(),
            set: set.into(),
            price,
            in_stock,
        }
    }

    #[test]
    fn picks_candidates() {
        let products = [
            product(1, "Delver of Secrets - Foil", "Innistrad", 5.0, true),
            product(
                2,
                "Delver of Secrets (Retro Frame)",
                "Innistrad Remastered",
                1.2,
                true,
            ),
            product(3, "Delver Of Secrets", "Innistrad", 0.15, true),
            product(
                4,
                "Delver of Secrets",
                "Innistrad: Midnight Hunt",
                0.40,
                false,
            ),
            product(5, "Delver of Secrets", "Innistrad Remastered", 0.10, true),
            product(
                6,
                "Sir Bedivere's Scales - Delver of Secrets",
                "Secret Lair",
                9.0,
                true,
            ),
        ];
        let ids = |set| -> Vec<u64> {
            candidates("Delver of Secrets", set, &products)
                .iter()
                .map(|p| p.id)
                .collect()
        };
        // Its own printing first, then the cheapest plain one.
        assert_eq!(ids("Innistrad"), [3, 5, 2, 1, 4]);
        assert_eq!(ids("Magic 2014"), [5, 3, 2, 1, 4]);
        assert!(
            candidates(
                "Lim-Dûl's Vault",
                "",
                &[product(7, "Lim-Dul's Vault", "Alliances", 4.0, true)]
            )
            .len()
                == 1
        );
    }

    #[test]
    fn logged_in_or_not() {
        assert!(is_guest(
            r#"<!DOCTYPE html><html class="firefox is-guest skin-10"><head>"#
        ));
        assert!(!is_guest(
            r#"<!DOCTYPE html><html class="firefox is-customer skin-10"><head>"#
        ));
        assert_eq!(
            warning(
                r#"<div class="warning">Warning: No match for E-Mail Address and/or Password.<img"#
            ),
            Some("No match for E-Mail Address and/or Password.".into())
        );
    }

    #[test]
    fn search_urls() {
        assert_eq!(
            search_url("Lim-Dûl's Vault"),
            "https://www.manaleak.com/index.php?route=product/search&search=lim-dul%27s%20vault&limit=100"
        );
    }
}
