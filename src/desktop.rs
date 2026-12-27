//! The desktop entry and icon that put the window in app launchers.
//!
//! `cargo install` can only install the binary, so the binary carries its own
//! entry and icon and writes them with `--install-desktop` (`make install`
//! runs that after `cargo install`). The entry starts this binary by its full
//! path, as launchers don't always have `~/.cargo/bin` on their `PATH`.

use super::Result;
use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const NAME: &str = env!("CARGO_PKG_NAME");
const ICON: &str = include_str!("../assets/spellslinger.svg");

/// `$XDG_DATA_HOME`, else `~/.local/share`.
fn data_home() -> Result<PathBuf> {
    match env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => {
            Ok(PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".local/share"))
        }
    }
}

fn entry_path(data: &Path, name: &str) -> PathBuf {
    data.join("applications").join(format!("{name}.desktop"))
}

fn icon_path(data: &Path, name: &str) -> PathBuf {
    data.join("icons/hicolor/scalable/apps")
        .join(format!("{name}.svg"))
}

/// Remove the old name's entry and icon, if they're there.
fn remove_old(data: &Path) -> Result<()> {
    let old = crate::migrate::OLD_NAME;
    for file in [entry_path(data, old), icon_path(data, old)] {
        match std::fs::remove_file(&file) {
            Ok(()) => println!("Removed {}", file.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("couldn't remove {}: {e}", file.display()).into()),
        }
    }
    Ok(())
}

/// A path for an Exec line: quoted, with the characters the desktop entry
/// spec says to escape inside quotes escaped, and % doubled.
fn exec_quote(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The desktop entry, starting the window from `exe`. Its name matches the
/// window's app id, so compositors and docks tie the two together.
fn entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]
Type=Application
Name=Spellslinger
GenericName=Card Search
Comment={}
Exec={} --gui
Icon={NAME}
Terminal=false
Categories=Game;CardGame;
Keywords=mtg;magic;gathering;scryfall;archidekt;edhrec;cards;decks;
StartupWMClass={NAME}
",
        "Search Magic: The Gathering cards, decks and shop prices",
        exec_quote(exe)
    )
}

/// Write the desktop entry and icon for this binary.
pub fn install() -> Result<()> {
    let exe = env::current_exe()?;
    let data = data_home()?;
    remove_old(&data)?;
    let (entry_file, icon_file) = (entry_path(&data, NAME), icon_path(&data, NAME));
    for file in [&entry_file, &icon_file] {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(&icon_file, ICON)?;
    std::fs::write(&entry_file, entry(&exe))?;
    refresh(&data);
    println!("Installed {}", entry_file.display());
    println!("Installed {}", icon_file.display());
    println!(
        "Spellslinger should now be in your app launcher (starting {}).",
        exe.display()
    );
    Ok(())
}

/// Remove the desktop entry and icon.
pub fn uninstall() -> Result<()> {
    let data = data_home()?;
    remove_old(&data)?;
    for file in [entry_path(&data, NAME), icon_path(&data, NAME)] {
        match std::fs::remove_file(&file) {
            Ok(()) => println!("Removed {}", file.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("couldn't remove {}: {e}", file.display()).into()),
        }
    }
    refresh(&data);
    Ok(())
}

/// Tell the desktop about the change, where the tools for that are installed
/// (most launchers notice new files by themselves anyway).
fn refresh(data: &Path) {
    let quiet = |program: &str, args: &[&Path]| {
        let _ = Command::new(program)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    quiet("update-desktop-database", &[&data.join("applications")]);
    quiet("gtk-update-icon-cache", &[&data.join("icons/hicolor")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_exec_paths() {
        assert_eq!(
            exec_quote(Path::new("/home/a b/.cargo/bin/spellslinger")),
            "\"/home/a b/.cargo/bin/spellslinger\""
        );
        assert_eq!(
            exec_quote(Path::new("/odd/$x\"y%z")),
            "\"/odd/\\$x\\\"y%%z\""
        );
    }

    #[test]
    fn entry_starts_the_window() {
        let entry = entry(Path::new("/usr/bin/spellslinger"));
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=\"/usr/bin/spellslinger\" --gui\n"));
        assert!(entry.contains("\nIcon=spellslinger\n"));
        assert!(entry.contains("\nStartupWMClass=spellslinger\n"));
    }

    #[test]
    fn icon_is_svg() {
        assert!(ICON.trim_start().starts_with("<svg"));
    }
}
