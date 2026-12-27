use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, HeaderMap, HeaderValue},
};
mod archidekt;
mod bracket;
mod buylist;
mod combos;
mod desktop;
mod edhrec;
mod gui;
mod madhouse;
mod manaleak;
mod migrate;
mod settings;
mod shops;
mod vim;

use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::{
    env,
    error::Error,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinSet};

const BASE: &str = "https://api.scryfall.com";
const IMAGE_HOST: &str = "https://cards.scryfall.io";
/// Stop paging after this many cards so broad queries don't download thousands of images.
const MAX_CARDS: usize = 175;
/// Concurrent image downloads. cards.scryfall.io is a CDN with no rate limit,
/// and over HTTP/2 these are multiplexed on a single connection.
const DOWNLOAD_CONCURRENCY: usize = 32;
/// Viewers tried in order when $SCRYFALL_VIEWER isn't set.
const DEFAULT_VIEWERS: &[&str] = &["nsxiv", "sxiv", "imv", "feh"];

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Clone, Deserialize)]
struct ImageUris {
    normal: String,
}

#[derive(Debug, Clone, Deserialize)]
struct CardFace {
    image_uris: Option<ImageUris>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    mana_cost: String,
    #[serde(default)]
    type_line: String,
    #[serde(default)]
    oracle_text: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct Prices {
    usd: Option<String>,
    usd_foil: Option<String>,
    eur: Option<String>,
    eur_foil: Option<String>,
}

/// How many EUR and USD one GBP buys.
#[derive(Debug, Clone, Copy, Deserialize)]
struct Rates {
    #[serde(rename = "EUR")]
    eur: f64,
    #[serde(rename = "USD")]
    usd: f64,
}

/// Set once at startup; None if no exchange rate could be found, in which case
/// prices are shown in the currencies Scryfall gives.
static RATES: OnceLock<Option<Rates>> = OnceLock::new();

fn rates() -> Option<Rates> {
    RATES.get().copied().flatten()
}

const RATES_API: &str = "https://api.frankfurter.dev/v1/latest?base=GBP&symbols=EUR,USD";
/// Re-fetch the exchange rate after this long (ECB rates change daily).
const RATES_MAX_AGE: Duration = Duration::from_secs(12 * 60 * 60);

/// GBP exchange rates, cached in `cache` for a day. If they can't be fetched,
/// a cached rate of any age is used rather than none.
async fn load_rates(client: &Client, cache: &Path) -> Option<Rates> {
    let file = cache.join("gbp-rates.txt");
    let parse = |text: &str| {
        let (eur, usd) = text.trim().split_once(' ')?;
        Some(Rates {
            eur: eur.parse().ok()?,
            usd: usd.parse().ok()?,
        })
    };
    let cached = std::fs::read_to_string(&file).ok().and_then(|t| parse(&t));
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < RATES_MAX_AGE));
    if fresh && cached.is_some() {
        return cached;
    }

    #[derive(Deserialize)]
    struct Response {
        rates: Rates,
    }
    let fetched = async {
        let res = client
            .get(RATES_API)
            .timeout(Duration::from_secs(5))
            .send()
            .await?;
        res.error_for_status()?.json::<Response>().await
    };
    match fetched.await {
        Ok(Response { rates }) => {
            let _ = std::fs::write(&file, format!("{} {}\n", rates.eur, rates.usd));
            Some(rates)
        }
        Err(e) => {
            eprintln!("couldn't fetch GBP exchange rate: {e}");
            if cached.is_none() {
                eprintln!("showing prices in USD/EUR instead");
            }
            cached
        }
    }
}

impl Prices {
    /// The card's price in GBP, converted from the Cardmarket (EUR) price, or
    /// the TCGplayer (USD) price when there's no EUR one. Foil prices are used
    /// for foil-only printings; the bool says whether that happened.
    fn gbp(&self) -> Option<(f64, bool)> {
        let rates = rates()?;
        let num = |p: &Option<String>| p.as_deref().and_then(|p| p.parse::<f64>().ok());
        let in_gbp = |normal, foil, rate: f64| match (num(normal), num(foil)) {
            (Some(p), _) => Some((p / rate, false)),
            (None, Some(p)) => Some((p / rate, true)),
            (None, None) => None,
        };
        in_gbp(&self.eur, &self.eur_foil, rates.eur)
            .or_else(|| in_gbp(&self.usd, &self.usd_foil, rates.usd))
    }

    /// A value to add up for totals: GBP when there's an exchange rate,
    /// otherwise USD (see `format_total`).
    fn value(&self) -> f64 {
        if rates().is_some() {
            return self.gbp().map_or(0.0, |(p, _)| p);
        }
        let usd = self.usd.as_ref().or(self.usd_foil.as_ref());
        usd.and_then(|p| p.parse().ok()).unwrap_or(0.0)
    }

    /// e.g. "£0.92" or "£3.20 foil" for foil-only printings.
    fn label(&self) -> String {
        if rates().is_some() {
            return match self.gbp() {
                Some((p, false)) => format!("£{p:.2}"),
                Some((p, true)) => format!("£{p:.2} foil"),
                None => "no price".into(),
            };
        }
        // No exchange rate: show what Scryfall gave, e.g. "$1.52 €1.10".
        let pick = |normal: &Option<String>, foil: &Option<String>, sym: &str| match (normal, foil)
        {
            (Some(p), _) => Some(format!("{sym}{p}")),
            (None, Some(p)) => Some(format!("{sym}{p} foil")),
            (None, None) => None,
        };
        let parts: Vec<String> = [
            pick(&self.usd, &self.usd_foil, "$"),
            pick(&self.eur, &self.eur_foil, "€"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if parts.is_empty() {
            "no price".into()
        } else {
            parts.join(" ")
        }
    }
}

/// A total of `Prices::value`s, in the matching currency.
fn format_total(total: f64) -> String {
    let symbol = if rates().is_some() { "£" } else { "$" };
    format!("{symbol}{total:.2}")
}

#[derive(Debug, Clone, Deserialize)]
struct Card {
    id: String,
    name: String,
    /// Absent on double-faced cards; those have per-face images instead.
    image_uris: Option<ImageUris>,
    #[serde(default)]
    card_faces: Vec<CardFace>,
    #[serde(default)]
    prices: Prices,
    #[serde(default)]
    type_line: String,
    #[serde(default)]
    scryfall_uri: String,
    #[serde(default)]
    mana_cost: String,
    #[serde(default)]
    oracle_text: String,
    #[serde(default)]
    set_name: String,
    #[serde(default)]
    rarity: String,
    /// Format name to "legal", "not_legal", "banned" or "restricted".
    #[serde(default)]
    legalities: std::collections::HashMap<String, String>,
    /// The card's colour identity, e.g. ["R", "U", "W"].
    #[serde(default)]
    color_identity: Vec<String>,
    /// On the Commander Game Changers list, which limits it to bracket 3+.
    #[serde(default)]
    game_changer: bool,
    /// The set's code, e.g. "mh3".
    #[serde(default)]
    set: String,
    /// e.g. "2024-06-14".
    #[serde(default)]
    released_at: String,
    /// The same for every printing of the card.
    #[serde(default)]
    oracle_id: Option<String>,
    /// The API search for every printing of the card.
    #[serde(default)]
    prints_search_uri: String,
}

/// An image to show, plus the name it's displayed under in the viewer.
struct Image {
    path: PathBuf,
    label: String,
}

impl Card {
    /// The name Scryfall's collection lookup and EDHREC know a card by: the
    /// front face's, for double-faced cards.
    fn front_name(&self) -> &str {
        front_face(&self.name)
    }

    /// Whether the card can lead a Commander deck: a legendary creature (on
    /// its front face), or one that says it can be your commander.
    fn can_be_commander(&self) -> bool {
        let front_type = match self.card_faces.first() {
            Some(face) if !face.type_line.is_empty() => face.type_line.as_str(),
            _ => self.type_line.split(" // ").next().unwrap_or_default(),
        };
        let says_so = std::iter::once(self.oracle_text.as_str())
            .chain(self.card_faces.iter().map(|f| f.oracle_text.as_str()))
            .any(|text| text.contains("can be your commander"));
        (front_type.contains("Legendary") && front_type.contains("Creature")) || says_so
    }

    /// Whether every colour in this card's identity is in `identity` (so it
    /// can go in a deck led by a commander with that identity).
    fn fits_identity(&self, identity: &[String]) -> bool {
        self.color_identity.iter().all(|c| identity.contains(c))
    }

    /// One URL for normal cards, one per face for double-faced cards.
    fn image_urls(&self) -> Vec<&str> {
        match &self.image_uris {
            Some(uris) => vec![uris.normal.as_str()],
            None => self
                .card_faces
                .iter()
                .filter_map(|f| f.image_uris.as_ref())
                .map(|u| u.normal.as_str())
                .collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct CardList {
    data: Vec<Card>,
    next_page: Option<String>,
}

fn build_client() -> reqwest::Result<Client> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));

    Client::builder()
        .user_agent(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ))
        .default_headers(headers)
        .timeout(Duration::from_secs(10))
        .build()
}

/// $XDG_CACHE_HOME/spellslinger, falling back to ~/.cache/spellslinger.
fn cache_dir() -> Result<PathBuf> {
    let base = match env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".cache"),
    };
    let dir = base.join(env!("CARGO_PKG_NAME"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Download `url` to `path`, returning the bytes too.
async fn download(client: &Client, url: &str, path: &Path) -> Result<bytes::Bytes> {
    let bytes = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    // Write then rename, so an interrupted download never leaves a truncated
    // file in the cache that would be treated as valid next time.
    let tmp = path.with_extension("part");
    tokio::fs::write(&tmp, &bytes).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(bytes)
}

/// Print a message, and also show it as a notification when there's no
/// terminal to see it (e.g. when started from a launcher).
fn report(message: &str) {
    if io::stderr().is_terminal() {
        eprintln!("{message}");
    } else {
        notify(message);
    }
}

fn notify(message: &str) {
    eprintln!("{message}");
    let _ = Command::new("notify-send")
        .args(["-a", env!("CARGO_PKG_NAME"), "Buy list", message])
        .status();
}

/// "Fable of the Mirror-Breaker" for "Fable of the Mirror-Breaker // Reflection
/// of Kiki-Jiki"; other names are unchanged.
fn front_face(name: &str) -> &str {
    name.split(" // ").next().unwrap_or(name)
}

/// Scryfall's /cards/collection takes at most this many identifiers per request.
const COLLECTION_BATCH: usize = 75;

/// A card reference for Scryfall's /cards/collection.
#[derive(Serialize)]
#[serde(untagged)]
enum Identifier<'a> {
    Id {
        id: &'a str,
    },
    Printing {
        set: &'a str,
        collector_number: &'a str,
    },
    Name {
        name: &'a str,
    },
}

#[derive(Deserialize)]
struct CollectionResponse {
    data: Vec<Card>,
    #[serde(default)]
    not_found: Vec<IgnoredAny>,
}

/// Look up many cards at once, in batches. Cards Scryfall can't find are
/// skipped with a warning; the rest come back in request order.
async fn scryfall_collection(
    client: &Client,
    identifiers: Vec<Identifier<'_>>,
) -> Result<Vec<Card>> {
    let mut cards = Vec::new();
    for batch in identifiers.chunks(COLLECTION_BATCH) {
        let res: CollectionResponse = client
            .post(format!("{BASE}/cards/collection"))
            .json(&CollectionRequest { identifiers: batch })
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if !res.not_found.is_empty() {
            eprintln!("{} card(s) not found on Scryfall", res.not_found.len());
        }
        cards.extend(res.data);
    }
    Ok(cards)
}

#[derive(Serialize)]
struct CollectionRequest<'a, 'b> {
    identifiers: &'b [Identifier<'a>],
}

/// Downloads card images in the background as cards are added, so
/// downloads overlap with whatever API paging is still going on.
struct Fetcher {
    client: Client,
    cache: PathBuf,
    semaphore: Arc<Semaphore>,
    downloads: JoinSet<bool>,
    images: Vec<Image>,
    cards: usize,
}

impl Fetcher {
    fn new(client: &Client, cache: &Path) -> Self {
        Fetcher {
            client: client.clone(),
            cache: cache.to_owned(),
            semaphore: Arc::new(Semaphore::new(DOWNLOAD_CONCURRENCY)),
            downloads: JoinSet::new(),
            images: Vec::new(),
            cards: 0,
        }
    }

    /// Queue every face of `card`. `prefix` goes before the card name in the
    /// label, e.g. "[Creature] 2x ".
    fn add(&mut self, card: &Card, prefix: &str) {
        self.cards += 1;
        let price = card.prices.label();
        for (face, url) in card.image_urls().into_iter().enumerate() {
            let path = self.cache.join(format!("{}-{face}.jpg", card.id));
            let back = if face > 0 { " (back)" } else { "" };
            let n = self.images.len() + 1;
            self.images.push(Image {
                path: path.clone(),
                label: format!("{n:03} {prefix}{}{back} - {price}", card.name),
            });
            if path.exists() {
                continue;
            }

            let (client, url, name) = (self.client.clone(), url.to_owned(), card.name.clone());
            let semaphore = self.semaphore.clone();
            self.downloads.spawn(async move {
                let _permit = semaphore.acquire_owned().await.expect("semaphore closed");
                let result = download(&client, &url, &path).await.map(drop);
                if let Err(e) = &result {
                    eprintln!("failed to download {name}: {e}");
                }
                result.is_ok()
            });
        }
    }

    /// Wait for all downloads. Returns images in the order they were added,
    /// minus any that failed to download.
    async fn finish(self) -> Result<Vec<Image>> {
        let Fetcher {
            downloads,
            mut images,
            cards,
            ..
        } = self;
        if cards == 0 {
            return Ok(images);
        }
        let fetched = downloads.len();
        downloads.join_all().await;
        eprintln!("{cards} card(s), {fetched} image(s) downloaded, rest cached");

        images.retain(|img| img.path.exists());
        if images.is_empty() {
            return Err("no images could be downloaded".into());
        }
        Ok(images)
    }
}

/// Run a Scryfall search and fetch the result images, in search-result order.
async fn search_and_fetch(client: &Client, query: &str, cache: &Path) -> Result<Vec<Image>> {
    let mut fetcher = Fetcher::new(client, cache);
    let mut request = client
        .get(format!("{BASE}/cards/search"))
        .query(&[("q", query), ("order", "edhrec")]);

    loop {
        let res = request.send().await?;
        if res.status() == StatusCode::NOT_FOUND {
            break; // Scryfall returns 404 for "no matches"
        }
        let page: CardList = res.error_for_status()?.json().await?;

        for card in page.data.iter().take(MAX_CARDS - fetcher.cards) {
            fetcher.add(card, "");
        }

        match page.next_page {
            Some(next) if fetcher.cards < MAX_CARDS => request = client.get(next),
            _ => break,
        }
    }
    fetcher.finish().await
}

/// Let the user choose one of `lines` with fzf in a terminal, otherwise rofi
/// or dmenu ($SCRYFALL_PICKER overrides). Returns None if they cancelled.
fn pick(lines: &[String], prompt: &str) -> Result<Option<String>> {
    let fzf_prompt = format!("--prompt={prompt}> ");
    let candidates: Vec<Vec<String>> = match env::var("SCRYFALL_PICKER") {
        Ok(picker) => vec![picker.split_whitespace().map(String::from).collect()],
        Err(_) => {
            let fzf = vec!["fzf".into(), fzf_prompt];
            let noctalia = ["noctalia", "dmenu", "-p", prompt]
                .map(String::from)
                .to_vec();
            let rofi = ["rofi", "-dmenu", "-i", "-p", prompt]
                .map(String::from)
                .to_vec();
            let dmenu = ["dmenu", "-i", "-l", "20", "-p", prompt]
                .map(String::from)
                .to_vec();
            if io::stdin().is_terminal() {
                vec![fzf, noctalia, rofi, dmenu]
            } else {
                vec![noctalia, rofi, dmenu]
            }
        }
    };

    for cmd in &candidates {
        let Some((program, args)) = cmd.split_first() else {
            return Err("SCRYFALL_PICKER is empty".into());
        };
        let mut child = match Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        child
            .stdin
            .take()
            .expect("piped")
            .write_all(lines.join("\n").as_bytes())?;
        let out = child.wait_with_output()?;
        let choice = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches('\n')
            .to_owned();
        return Ok((out.status.success() && !choice.is_empty()).then_some(choice));
    }
    Err("no picker found (tried fzf, noctalia, rofi, dmenu); set SCRYFALL_PICKER".into())
}

/// Make a directory of symlinks named after each card and its price, so the
/// viewer's status bar / title (which shows the file name) shows the price.
/// Returns the directory and the link names, relative to it.
fn make_links(images: &[Image], cache: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
    let dir = cache.join(format!("view-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir(&dir)?;

    let names = images
        .iter()
        .map(|img| {
            // "/" can't appear in a file name; split cards use " // ".
            let name = PathBuf::from(format!("{}.jpg", img.label.replace('/', "|")));
            std::os::unix::fs::symlink(&img.path, dir.join(&name))?;
            Ok(name)
        })
        .collect::<Result<_>>()?;
    Ok((dir, names))
}

/// Open the images in a viewer and block until it exits. Paths are relative
/// to `dir`, which becomes the viewer's working directory.
fn view(dir: &Path, paths: &[PathBuf]) -> Result<()> {
    // Lets the nsxiv key-handler call back into this exact binary even when
    // it isn't on the viewer's PATH.
    let exe = env::current_exe()?;

    // $SCRYFALL_VIEWER may include arguments, e.g. "nsxiv -t".
    if let Ok(viewer) = env::var("SCRYFALL_VIEWER") {
        let mut parts = viewer.split_whitespace();
        let program = parts.next().ok_or("SCRYFALL_VIEWER is empty")?;
        Command::new(program)
            .current_dir(dir)
            .env("SPELLSLINGER", &exe)
            .args(parts)
            .args(paths)
            .status()?;
        return Ok(());
    }

    for program in DEFAULT_VIEWERS {
        match Command::new(program)
            .current_dir(dir)
            .env("SPELLSLINGER", &exe)
            .args(paths)
            .status()
        {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(format!(
        "no image viewer found (tried {}); install one or set SCRYFALL_VIEWER",
        DEFAULT_VIEWERS.join(", ")
    )
    .into())
}

enum Mode {
    Search(String),
    /// Pick from an Archidekt user's decks.
    Decks(String),
    /// One Archidekt deck, by URL, id or `--list-decks` line.
    Deck(String),
    /// Everything on the buy list.
    BuyList,
    /// Print an Archidekt user's decks, one per line, for a launcher.
    ListDecks(String),
}

async fn run(mode: Mode) -> Result<bool> {
    let client = build_client()?;
    let cache = cache_dir()?;
    // Deck listings show no prices, so skip the exchange rate for those.
    if !matches!(mode, Mode::ListDecks(_)) {
        let _ = RATES.set(load_rates(&client, &cache).await);
    }

    // Open the connection to the image CDN while the API requests are in
    // flight, so the TLS handshake is done when the first download starts.
    let warm = client.clone();
    tokio::spawn(async move { warm.head(IMAGE_HOST).send().await });

    let images = match mode {
        Mode::Search(query) => {
            let images = search_and_fetch(&client, &query, &cache).await?;
            if images.is_empty() {
                report(&format!("no cards matched: {query}"));
            }
            images
        }
        Mode::Decks(user) => {
            let decks = archidekt::list_decks(&client, &user).await?;
            if decks.is_empty() {
                report(&format!("no public Archidekt decks found for {user}"));
                return Ok(false);
            }
            let lines: Vec<String> = decks.iter().map(|d| d.menu_line()).collect();
            let Some(choice) = pick(&lines, "deck")? else {
                return Ok(false);
            };
            let id = archidekt::parse_deck_id(&choice).ok_or("unrecognised deck choice")?;
            archidekt::fetch_deck(&client, id, &cache).await?
        }
        Mode::BuyList => buylist::fetch(&client, &cache).await?,
        Mode::ListDecks(user) => {
            let decks = archidekt::list_decks(&client, &user).await?;
            if decks.is_empty() {
                report(&format!("no public Archidekt decks found for {user}"));
                return Ok(false);
            }
            let mut out = io::stdout().lock();
            for deck in decks {
                // A closed pipe just means the reader has seen enough.
                if writeln!(out, "{}", deck.menu_line()).is_err() {
                    break;
                }
            }
            return Ok(true);
        }
        Mode::Deck(arg) => {
            let id = archidekt::parse_deck_id(&arg)
                .ok_or_else(|| format!("not an Archidekt deck URL or id: {arg}"))?;
            archidekt::fetch_deck(&client, id, &cache).await?
        }
    };
    if images.is_empty() {
        return Ok(false);
    }

    let (dir, names) = make_links(&images, &cache)?;
    let result = view(&dir, &names);
    let _ = std::fs::remove_dir_all(&dir);
    result?;
    Ok(true)
}

fn usage() -> ExitCode {
    let name = env!("CARGO_PKG_NAME");
    eprintln!("usage: {name} [--gui [scryfall query]]   (open the search window)");
    eprintln!("       {name} <scryfall query>");
    eprintln!("       {name} --decks [archidekt user]   (default: $ARCHIDEKT_USER, then Settings)");
    eprintln!("       {name} --deck <archidekt deck url or id>");
    eprintln!("       {name} --buy-list   (view the buy list)");
    eprintln!("       {name} --list-decks [archidekt user]   (one per line, for launchers)");
    eprintln!("example: {name} 'id<=ur t:instant cmc<=1'");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    migrate::folders();
    let desktop = match env::args().nth(1).as_deref() {
        Some("--install-desktop") => Some(desktop::install()),
        Some("--uninstall-desktop") => Some(desktop::uninstall()),
        _ => None,
    };
    if let Some(result) = desktop {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            report(&format!("error: {e}"));
            return ExitCode::FAILURE;
        }
    };
    if env::args().len() <= 1 || env::args().nth(1).as_deref() == Some("--gui") {
        let query = env::args().skip(2).collect::<Vec<_>>().join(" ");
        return match gui::run(runtime.handle().clone(), query) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                report(&format!("error: {e}"));
                ExitCode::FAILURE
            }
        };
    }
    runtime.block_on(cli())
}

async fn cli() -> ExitCode {
    let handler = match env::args().nth(1).as_deref() {
        Some("--add-to-buy-list") => Some(true),
        Some("--remove-from-buy-list") => Some(false),
        _ => None,
    };
    if let Some(adding) = handler {
        let result = if adding {
            buylist::add().await
        } else {
            buylist::remove().await
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                notify(&format!("error: {e}"));
                ExitCode::FAILURE
            }
        };
    }

    let args: Vec<String> = env::args().skip(1).collect();
    let mode = match args.first().map(String::as_str) {
        Some(flag @ ("--decks" | "--list-decks")) => {
            match args
                .get(1)
                .cloned()
                .or_else(|| env::var("ARCHIDEKT_USER").ok())
                .or_else(|| Some(settings::Settings::load().archidekt_username))
            {
                Some(user) if !user.is_empty() && flag == "--decks" => Mode::Decks(user),
                Some(user) if !user.is_empty() => Mode::ListDecks(user),
                _ => return usage(),
            }
        }
        // A launcher may pass a chosen --list-decks line unquoted, as many words.
        Some("--deck") if args.len() > 1 => Mode::Deck(args[1..].join(" ")),
        Some("--deck") => return usage(),
        Some("--buy-list") => Mode::BuyList,
        _ => {
            let query = args.join(" ");
            if query.trim().is_empty() {
                return usage();
            }
            Mode::Search(query)
        }
    };

    match run(mode).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            report(&format!("error: {e}"));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(value: serde_json::Value) -> Card {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn game_changers() {
        let rhystic =
            card(serde_json::json!({"id": "1", "name": "Rhystic Study", "game_changer": true}));
        assert!(rhystic.game_changer);
        // Cards from before Scryfall had the field aren't.
        assert!(!card(serde_json::json!({"id": "2", "name": "Sol Ring"})).game_changer);
    }

    #[test]
    fn commanders() {
        let kykar = card(serde_json::json!({"id": "1", "name": "Kykar, Wind's Fury",
            "type_line": "Legendary Creature — Bird Wizard", "color_identity": ["R", "U", "W"]}));
        assert!(kykar.can_be_commander());
        let altar = card(serde_json::json!({"id": "2", "name": "Ashnod's Altar",
            "type_line": "Artifact", "color_identity": []}));
        assert!(!altar.can_be_commander());
        let walker = card(
            serde_json::json!({"id": "3", "name": "Teferi, Temporal Archmage",
            "type_line": "Legendary Planeswalker — Teferi",
            "oracle_text": "Teferi, Temporal Archmage can be your commander."}),
        );
        assert!(walker.can_be_commander());
        // Only the front face counts.
        let fable = card(serde_json::json!({"id": "4",
        "name": "Fable of the Mirror-Breaker // Reflection of Kiki-Jiki",
        "type_line": "Enchantment — Saga // Enchantment Creature — Goblin Shaman",
        "card_faces": [
            {"name": "Fable of the Mirror-Breaker", "type_line": "Enchantment — Saga"},
            {"name": "Reflection of Kiki-Jiki", "type_line": "Enchantment Creature — Goblin Shaman"},
        ]}));
        assert!(!fable.can_be_commander());
    }

    #[test]
    fn identity() {
        let identity = vec!["R".to_owned(), "U".to_owned(), "W".to_owned()];
        let bolt =
            card(serde_json::json!({"id": "1", "name": "Lightning Bolt", "color_identity": ["R"]}));
        let ring = card(serde_json::json!({"id": "2", "name": "Sol Ring", "color_identity": []}));
        let cultivate =
            card(serde_json::json!({"id": "3", "name": "Cultivate", "color_identity": ["G"]}));
        assert!(bolt.fits_identity(&identity));
        assert!(ring.fits_identity(&identity));
        assert!(!cultivate.fits_identity(&identity));
    }
}
