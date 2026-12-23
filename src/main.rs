use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, HeaderMap, HeaderValue},
};
use serde::Deserialize;
use std::{
    env,
    error::Error,
    io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    sync::Arc,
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

#[derive(Debug, Deserialize)]
struct ImageUris {
    normal: String,
}

#[derive(Debug, Deserialize)]
struct CardFace {
    image_uris: Option<ImageUris>,
}

#[derive(Debug, Deserialize)]
struct Card {
    id: String,
    name: String,
    /// Absent on double-faced cards; those have per-face images instead.
    image_uris: Option<ImageUris>,
    #[serde(default)]
    card_faces: Vec<CardFace>,
}

impl Card {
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
        .user_agent(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")))
        .default_headers(headers)
        .timeout(Duration::from_secs(10))
        .build()
}

/// $XDG_CACHE_HOME/scryfall-launcher, falling back to ~/.cache/scryfall-launcher.
fn cache_dir() -> Result<PathBuf> {
    let base = match env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".cache"),
    };
    let dir = base.join(env!("CARGO_PKG_NAME"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn download(client: &Client, url: &str, path: &Path) -> Result<()> {
    let bytes = client.get(url).send().await?.error_for_status()?.bytes().await?;
    // Write then rename, so an interrupted download never leaves a truncated
    // file in the cache that would be treated as valid next time.
    let tmp = path.with_extension("part");
    tokio::fs::write(&tmp, &bytes).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

/// Run the search and fetch images as each result page arrives, so downloads
/// overlap with paging. Returns image paths in search-result order.
async fn search_and_fetch(client: &Client, query: &str, cache: &Path) -> Result<Vec<PathBuf>> {
    let semaphore = Arc::new(Semaphore::new(DOWNLOAD_CONCURRENCY));
    let mut downloads = JoinSet::new();
    let mut paths = Vec::new();
    let mut card_count = 0;

    let mut request = client
        .get(format!("{BASE}/cards/search"))
        .query(&[("q", query), ("order", "edhrec")]);

    loop {
        let res = request.send().await?;
        if res.status() == StatusCode::NOT_FOUND {
            break; // Scryfall returns 404 for "no matches"
        }
        let page: CardList = res.error_for_status()?.json().await?;

        for card in page.data.iter().take(MAX_CARDS - card_count) {
            card_count += 1;
            for (face, url) in card.image_urls().into_iter().enumerate() {
                let path = cache.join(format!("{}-{face}.jpg", card.id));
                paths.push(path.clone());
                if path.exists() {
                    continue;
                }

                let (client, url, name) = (client.clone(), url.to_owned(), card.name.clone());
                let semaphore = semaphore.clone();
                downloads.spawn(async move {
                    let _permit = semaphore.acquire_owned().await.expect("semaphore closed");
                    let result = download(&client, &url, &path).await;
                    if let Err(e) = &result {
                        eprintln!("failed to download {name}: {e}");
                    }
                    result.is_ok()
                });
            }
        }

        match page.next_page {
            Some(next) if card_count < MAX_CARDS => request = client.get(next),
            _ => break,
        }
    }

    if card_count == 0 {
        return Ok(paths);
    }
    let fetched = downloads.len();
    downloads.join_all().await;
    eprintln!("{card_count} card(s), {fetched} image(s) downloaded, rest cached");

    // Drop any image whose download failed.
    paths.retain(|p| p.exists());
    if card_count > 0 && paths.is_empty() {
        return Err("no images could be downloaded".into());
    }
    Ok(paths)
}

/// Open the images in a viewer and block until it exits.
fn view(paths: &[PathBuf]) -> Result<()> {
    // $SCRYFALL_VIEWER may include arguments, e.g. "nsxiv -t".
    if let Ok(viewer) = env::var("SCRYFALL_VIEWER") {
        let mut parts = viewer.split_whitespace();
        let program = parts.next().ok_or("SCRYFALL_VIEWER is empty")?;
        Command::new(program).args(parts).args(paths).status()?;
        return Ok(());
    }

    for program in DEFAULT_VIEWERS {
        match Command::new(program).args(paths).status() {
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

async fn run(query: &str) -> Result<bool> {
    let client = build_client()?;
    let cache = cache_dir()?;

    // Open the connection to the image CDN while the search is in flight, so
    // the TLS handshake is already done when the first download starts.
    let warm = client.clone();
    tokio::spawn(async move { warm.head(IMAGE_HOST).send().await });

    let paths = search_and_fetch(&client, query, &cache).await?;
    if paths.is_empty() {
        eprintln!("no cards matched: {query}");
        return Ok(false);
    }

    view(&paths)?;
    Ok(true)
}

#[tokio::main]
async fn main() -> ExitCode {
    let query = env::args().skip(1).collect::<Vec<_>>().join(" ");
    if query.trim().is_empty() {
        eprintln!("usage: {} <scryfall query>", env!("CARGO_PKG_NAME"));
        eprintln!("example: {} 'id<=ur t:instant cmc<=1'", env!("CARGO_PKG_NAME"));
        return ExitCode::from(2);
    }

    match run(&query).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
