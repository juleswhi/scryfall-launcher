//! Carrying things over from when the app was called scryfall-launcher: its
//! settings, buy list and cache folders, its keyring passwords, and its
//! desktop entry.

use std::{env, path::PathBuf};

/// The app's name before it was Spellslinger.
pub const OLD_NAME: &str = "scryfall-launcher";
const NAME: &str = env!("CARGO_PKG_NAME");

/// `$var`, else `~/<fallback>`.
fn base(var: &str, fallback: &str) -> Option<PathBuf> {
    match env::var_os(var).filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => env::var_os("HOME").map(|home| PathBuf::from(home).join(fallback)),
    }
}

/// Move the old config, data and cache folders to the new name, unless the
/// new ones already exist. Once at startup, before anything reads them.
pub fn folders() {
    for (var, fallback) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        let Some(base) = base(var, fallback) else {
            continue;
        };
        let (old, new) = (base.join(OLD_NAME), base.join(NAME));
        if old.is_dir()
            && !new.exists()
            && let Err(e) = std::fs::rename(&old, &new)
        {
            eprintln!("couldn't move {} to {}: {e}", old.display(), new.display());
        }
    }
}
