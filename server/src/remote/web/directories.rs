//! Lists one level of folders on the paired computer without opening a project.
use std::{
    collections::BTreeSet,
    path::{Component, PathBuf, MAIN_SEPARATOR_STR},
    time::Duration,
};

use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const PAGE_SIZE: usize = 256;

pub(super) async fn list(
    path: Option<String>,
    after: Option<String>,
    stop: CancellationToken,
) -> Option<Value> {
    static WORKERS: Semaphore = Semaphore::const_new(2);
    let work = async {
        let permit = WORKERS.acquire().await.ok()?;
        let cancelled = stop.clone();
        tokio::task::spawn_blocking(move || {
            // A slow mount can outlive the request; bound outstanding OS calls too.
            let _permit = permit;
            let folder = match path {
                Some(path) => PathBuf::from(path),
                None => dirs::home_dir()?,
            };
            if !folder.is_absolute()
                || folder.components().any(|part| matches!(part, Component::ParentDir))
            {
                return None;
            }
            #[cfg(windows)]
            if !matches!(folder.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_))) {
                return None;
            }
            let folder: PathBuf = folder.components().collect();
            let directory = super::super::project_files::Directory::root(&folder).ok()?;
            let mut names = BTreeSet::new();
            for entry in directory.entries().ok()? {
                if cancelled.is_cancelled() {
                    return None;
                }
                let Some(entry) = entry.ok()? else { continue };
                if !entry.directory || after.as_ref().is_some_and(|last| &entry.name <= last) {
                    continue;
                }
                names.insert(entry.name);
                if names.len() > PAGE_SIZE + 1 {
                    names.pop_last();
                }
            }
            let next = if names.len() > PAGE_SIZE {
                names.pop_last();
                names.last()
            } else {
                None
            };
            Some(json!({
                "type": "directories", "path": folder.to_str()?, "separator": MAIN_SEPARATOR_STR,
                "roots": roots(), "names": names, "next": next,
            }))
        })
        .await
        .ok()?
    };
    tokio::select! {
        biased;
        _ = stop.cancelled() => None,
        result = tokio::time::timeout(Duration::from_secs(4), work) => result.ok().flatten(),
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn listing_never_follows_a_link_in_a_manually_entered_folder_path() {
    let folder = tempfile::tempdir().unwrap();
    let link = folder.path().join("link");
    std::os::unix::fs::symlink(folder.path(), &link).unwrap();
    assert!(list(
        Some(link.to_str().unwrap().to_owned()),
        None,
        CancellationToken::new()
    )
    .await
    .is_none());
}

#[cfg(not(windows))]
fn roots() -> [&'static str; 1] {
    ["/"]
}

#[cfg(windows)]
fn roots() -> Vec<String> {
    // SAFETY: GetLogicalDrives takes no pointers and returns a drive letter bitmask.
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(index, _)| mask & (1 << index) != 0)
        .map(|(_, drive)| format!("{drive}:\\"))
        .collect()
}
