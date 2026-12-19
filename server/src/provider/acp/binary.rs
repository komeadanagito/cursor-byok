//! Locates the Antigravity CLI (`agy` / `antigravity`) and launches its ACP mode.
use std::path::PathBuf;

use crate::{Error, Result};

#[cfg(not(windows))]
const BINARY_NAMES: [&str; 2] = ["agy", "antigravity"];
// On Windows, `Antigravity.exe` is the Electron desktop app (NTFS is
// case-insensitive), so autodetection must only look for the `agy` CLI binary.
#[cfg(windows)]
const BINARY_NAMES: [&str; 1] = ["agy"];

/// The user's configured path wins, then PATH, then the usual install spots.
/// GUI apps commonly miss `~/.local/bin` in PATH, which is where `agy` lands
/// by default on Linux and macOS.
pub(super) fn locate(custom: Option<&str>) -> Result<PathBuf> {
    if let Some(custom) = custom.map(str::trim).filter(|value| !value.is_empty()) {
        let path = PathBuf::from(custom);
        if path.is_file() {
            return Ok(path);
        }
        return Err(Error::Config(format!(
            "Antigravity binary {custom} does not exist"
        )));
    }
    if let Some(found) = search_path() {
        return Ok(found);
    }
    for candidate in install_candidates() {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(Error::Config(
        "cannot find the Antigravity CLI: install agy or set its path in the channel settings"
            .into(),
    ))
}

fn search_path() -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&paths) {
        for name in binary_names() {
            let candidate = directory.join(&name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn install_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".gemini/bin"));
        roots.push(home.join(".gemini/antigravity/bin"));
        roots.push(home.join(".antigravity/bin"));
        roots.push(home.join(".local/bin"));
    }
    #[cfg(not(windows))]
    {
        roots.push(PathBuf::from("/opt/homebrew/bin"));
        roots.push(PathBuf::from("/usr/local/bin"));
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            // Check CLI `bin` subdirectories, never the Electron GUI root
            // (`Programs/antigravity/Antigravity.exe`).
            roots.push(PathBuf::from(&local).join("Programs/antigravity/bin"));
            roots.push(PathBuf::from(&local).join("antigravity/bin"));
        }
    }
    roots
        .into_iter()
        .flat_map(|root| binary_names().into_iter().map(move |name| root.join(name)))
        .collect()
}

fn binary_names() -> Vec<String> {
    BINARY_NAMES
        .into_iter()
        .flat_map(|name| {
            let bare = name.to_owned();
            #[cfg(windows)]
            {
                vec![format!("{bare}.exe"), bare]
            }
            #[cfg(not(windows))]
            {
                vec![bare]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_candidates_skip_electron_gui_executable() {
        let candidates = install_candidates();
        assert!(!candidates.iter().any(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("antigravity.exe"))
        }));
        assert!(!candidates.iter().any(|path| {
            path.parent().is_some_and(|parent| {
                parent
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    .ends_with("programs/antigravity")
            })
        }));
    }
}
