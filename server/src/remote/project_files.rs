//! Searches and previews files within one authorized local project.

mod directory;
mod legacy;
mod preview;
mod query;

#[cfg(test)]
mod tests;

use std::{
    io::{self, Read},
    path::{Component, Path},
    time::{Duration, Instant},
};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

pub(super) use directory::Directory;
use query::Search;

pub(super) const MAX_FILE_BYTES: u64 = 256 * 1024;

pub(super) enum Operation {
    Search(String),
    Children(String),
    Preview(String),
}

// T3 WorkspaceSearchIndex.ts caps its index at 25,000 entries. Count visited items,
// including ignored files, so a directory full of excluded children stays bounded.
const MAX_VISITS: usize = 25_000;
const MAX_DEPTH: usize = 48;
const MAX_PATH_BYTES: usize = 4096;
const MAX_IGNORE_BYTES: u64 = 64 * 1024;
const SCAN_TIME: Duration = Duration::from_millis(500);

pub(super) async fn answer(
    root: String,
    operation: Operation,
    grant: CancellationToken,
) -> Option<Value> {
    static WORKERS: Semaphore = Semaphore::const_new(2);
    let work = async {
        let permit = WORKERS.acquire().await.ok()?;
        let active = grant.clone();
        tokio::task::spawn_blocking(move || {
            // A timed-out syscall still occupies its permit until the OS returns.
            let _permit = permit;
            read(Path::new(&root), operation, &active)
        })
        .await
        .ok()?
    };
    tokio::select! {
        biased;
        _ = grant.cancelled() => None,
        result = tokio::time::timeout(Duration::from_secs(2), work) => result.ok().flatten(),
    }
}

fn read(root: &Path, operation: Operation, grant: &CancellationToken) -> Option<Value> {
    if grant.is_cancelled()
        || !root.is_absolute()
        || root.parent().is_none()
        || root.components().any(|part| match part {
            Component::ParentDir => true,
            Component::Normal(name) => name.eq_ignore_ascii_case(".git"),
            _ => false,
        })
    {
        return None;
    }
    let folder = match &operation {
        Operation::Children(path) => {
            if path.len() > MAX_PATH_BYTES || (!path.is_empty() && !path.split('/').all(valid_name))
            {
                return None;
            }
            Some(path.as_str())
        }
        _ => None,
    };
    let mut search = match &operation {
        Operation::Children(_) => Some(Search::default()),
        Operation::Search(query) => Some(Search::new(query)?),
        Operation::Preview(path) => {
            if path.len() > MAX_PATH_BYTES || !path.split('/').all(valid_name) {
                return None;
            }
            None
        }
    };
    let target = match &operation {
        Operation::Preview(path) => Some(path.as_str()),
        _ => None,
    };
    let mut scan = Scan {
        grant,
        folder,
        deadline: Instant::now() + SCAN_TIME,
        visits: 0,
        incomplete: false,
        rules: Vec::new(),
        search: search.as_mut(),
    };
    let dir = Directory::root(root).ok()?;
    let preview = scan.walk(&dir, "", target).ok()?;
    let incomplete = scan.incomplete;
    if grant.is_cancelled() {
        return None;
    }
    preview.or_else(|| search.map(|search| search.reply(incomplete)))
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.eq_ignore_ascii_case(".git")
        && !name.contains(['\\', ':', '\0', '\r', '\n'])
}

fn generated(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "dist"
            | "build"
            | ".next"
            | ".cache"
            | ".venv"
            | "__pycache__"
            | ".turbo"
            | ".gradle"
    )
}

struct Scan<'a> {
    grant: &'a CancellationToken,
    folder: Option<&'a str>,
    deadline: Instant,
    visits: usize,
    incomplete: bool,
    rules: Vec<[Option<Gitignore>; 2]>,
    search: Option<&'a mut Search>,
}

impl Scan<'_> {
    // T3 WorkspaceSearchIndex.decideByIgnoreFiles checks the nearest matching .ignore
    // before any .gitignore. Evaluating parents first also prunes ignored subtrees.
    fn ignored(&self, path: &str, directory: bool) -> bool {
        for kind in 0..2 {
            for matcher in self
                .rules
                .iter()
                .rev()
                .filter_map(|layer| layer[kind].as_ref())
            {
                let matched = matcher.matched(path, directory);
                if !matched.is_none() {
                    return matched.is_ignore();
                }
            }
        }
        false
    }

    fn walk(
        &mut self,
        dir: &Directory,
        prefix: &str,
        target: Option<&str>,
    ) -> io::Result<Option<Value>> {
        let rules = [
            load_rules(dir, prefix, ".ignore")?,
            load_rules(dir, prefix, ".gitignore")?,
        ];
        let entries = dir.entries()?;
        self.rules.push(rules);
        let (wanted, tail) = match target {
            Some(path) => match path.split_once('/') {
                Some((head, tail)) => (Some(head), Some(tail)),
                None => (Some(path), None),
            },
            None => (None, None),
        };
        for entry in entries {
            if self.visits >= MAX_VISITS
                || Instant::now() >= self.deadline
                || self.grant.is_cancelled()
            {
                self.incomplete = true;
                break;
            }
            self.visits += 1;
            let entry = match entry {
                Ok(Some(entry)) => entry,
                Ok(None) => continue,
                Err(_) => {
                    self.incomplete = true;
                    continue;
                }
            };
            let name = &entry.name;
            // A guessed preview must match an actual directory entry byte-for-byte,
            // even on a case-insensitive volume with case-sensitive ignore rules.
            if wanted.is_some_and(|item| item != name)
                || !valid_name(name)
                || (entry.directory && generated(name))
            {
                continue;
            }
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if path.len() > MAX_PATH_BYTES {
                self.incomplete = true;
                continue;
            }
            if self.ignored(&path, entry.directory) {
                continue;
            }
            if let Some(folder) = self.folder {
                if prefix == folder {
                    self.search
                        .as_mut()
                        .unwrap()
                        .consider(path, entry.directory);
                    continue;
                }
                if !entry.directory
                    || !(path == folder
                        || folder
                            .strip_prefix(&path)
                            .is_some_and(|rest| rest.starts_with('/')))
                {
                    continue;
                }
            }
            if entry.directory {
                if self.rules.len() >= MAX_DEPTH {
                    self.incomplete = true;
                    continue;
                }
                if wanted.is_none() || tail.is_some() {
                    match dir
                        .child(name)
                        .and_then(|child| self.walk(&child, &path, tail))
                    {
                        Ok(Some(reply)) => return Ok(Some(reply)),
                        Ok(None) => {}
                        Err(_) => self.incomplete = true,
                    }
                }
            } else if wanted.is_some() && tail.is_none() {
                return Ok(preview::read(dir.file(name)?, &path));
            }
            if self.folder.is_some() {
                break;
            }
            if let Some(search) = self.search.as_mut() {
                search.consider(path, entry.directory);
            }
            if wanted.is_some() {
                break;
            }
        }
        self.rules.pop();
        Ok(None)
    }
}

fn load_rules(dir: &Directory, prefix: &str, name: &str) -> io::Result<Option<Gitignore>> {
    let file = match dir.file(name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut rules = String::new();
    file.take(MAX_IGNORE_BYTES + 1).read_to_string(&mut rules)?;
    if rules.len() as u64 > MAX_IGNORE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut builder = GitignoreBuilder::new(if prefix.is_empty() { "." } else { prefix });
    for line in rules.trim_start_matches('\u{feff}').lines() {
        builder.add_line(None, line).map_err(io::Error::other)?;
    }
    builder.build().map(Some).map_err(io::Error::other)
}
