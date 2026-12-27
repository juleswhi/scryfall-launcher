//! Saved settings: the Archidekt username, theme and so on in a JSON file, and its password in
//! the desktop keyring (Secret Service, via libsecret's `secret-tool`), so it
//! never sits on disk in plain text.

use super::Result;
use serde::{Deserialize, Serialize};
use std::{
    env,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub archidekt_username: String,
    /// Vim-style keys: normal/insert modes, hjkl between cards, hints.
    #[serde(default)]
    pub vim_mode: bool,
    /// The colour theme's name (see `gui::theme::THEMES`).
    #[serde(default)]
    pub theme: String,
    /// Added to every search, e.g. "f:commander".
    #[serde(default)]
    pub search_prompt: String,
    /// The deck `ga`/`gr` add to and remove from outside a deck: the one last
    /// opened or added to.
    #[serde(default)]
    pub quick_deck: Option<DeckRef>,
    /// The Manaleak account's email (its password is in the keyring).
    #[serde(default)]
    pub manaleak_email: String,
}

/// A deck, by id and (for messages) name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeckRef {
    pub id: u64,
    pub name: String,
}

impl DeckRef {
    pub fn of(deck: &crate::archidekt::DeckSummary) -> DeckRef {
        DeckRef {
            id: deck.id,
            name: deck.name.clone(),
        }
    }
}

/// $XDG_CONFIG_HOME/spellslinger/settings.json, falling back to
/// ~/.config/spellslinger/settings.json.
fn path() -> Result<PathBuf> {
    let base = match env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".config"),
    };
    Ok(base.join(env!("CARGO_PKG_NAME")).join("settings.json"))
}

impl Settings {
    /// Whether settings have ever been saved (false on the first run).
    pub fn exist() -> bool {
        path().is_ok_and(|p| p.exists())
    }

    /// The saved settings, or defaults if there are none yet.
    pub fn load() -> Settings {
        path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)? + "\n")?;
        Ok(())
    }
}

const KEYRING_SERVICE: &str = env!("CARGO_PKG_NAME");

fn secret_tool(args: &[&str]) -> Command {
    let mut cmd = Command::new("secret-tool");
    cmd.args(args);
    cmd
}

/// Which site a saved password is for (its keyring attribute).
#[derive(Clone, Copy)]
pub enum Site {
    Archidekt,
    Manaleak,
}

impl Site {
    fn key(self) -> &'static str {
        match self {
            Site::Archidekt => "archidekt",
            Site::Manaleak => "manaleak",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Site::Archidekt => "Archidekt",
            Site::Manaleak => "Manaleak",
        }
    }
}

/// The password saved for `username` on `site`, if any. One saved under the
/// app's old name is moved to the new one.
pub fn load_password(site: Site, username: &str) -> Option<String> {
    if let Some(password) = lookup(KEYRING_SERVICE, site, username) {
        return Some(password);
    }
    let password = lookup(crate::migrate::OLD_NAME, site, username)?;
    if save_password(site, username, &password).is_ok() {
        let _ = secret_tool(&[
            "clear",
            "service",
            crate::migrate::OLD_NAME,
            site.key(),
            username,
        ])
        .stderr(Stdio::null())
        .status();
    }
    Some(password)
}

fn lookup(service: &str, site: Site, username: &str) -> Option<String> {
    let out = secret_tool(&["lookup", "service", service, site.key(), username])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let password = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && !password.is_empty()).then_some(password)
}

pub fn save_password(site: Site, username: &str, password: &str) -> Result<()> {
    let label = format!("{KEYRING_SERVICE}: {} ({username})", site.name());
    let mut child = secret_tool(&[
        "store",
        "--label",
        &label,
        "service",
        KEYRING_SERVICE,
        site.key(),
        username,
    ])
    .stdin(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|e| format!("couldn't run secret-tool (install libsecret): {e}"))?;
    // The password goes in on stdin, never on the command line.
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(password.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(format!(
            "couldn't save the password to the keyring: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .into());
    }
    Ok(())
}

pub fn forget_password(site: Site, username: &str) {
    let _ = secret_tool(&["clear", "service", KEYRING_SERVICE, site.key(), username])
        .stderr(Stdio::null())
        .status();
}
