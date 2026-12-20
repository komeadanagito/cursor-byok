//! Ranks relative project paths with T3's workspace query and shared search scoring rules.

use globset::{GlobBuilder, GlobMatcher};
use serde_json::{json, Value};

const LIMIT: usize = 100;

enum Filter {
    Glob(GlobMatcher, bool),
    ExcludeExtension(String),
    ExcludeWord(String),
    ExcludeFolder(String),
}

#[derive(Default)]
pub(super) struct Search {
    extensions: Vec<String>,
    filters: Vec<Filter>,
    fuzzy: Vec<String>,
    results: Vec<(usize, String, bool)>,
    truncated: bool,
}

impl Search {
    // WorkspaceEntries.search and WorkspaceSearchIndex.parseGlobQuery in T3 7f1fc05.
    pub(super) fn new(query: &str) -> Option<Self> {
        if query.len() > 512 || query.contains('\0') {
            return None;
        }
        let mut search = Self::default();
        let query = strip_path_prefix(query.trim()).replace('[', "");
        for (index, word) in query.split_whitespace().enumerate() {
            if index >= 32 {
                return None;
            }
            let excluded = word.starts_with('!') && word.encode_utf16().count() > 3;
            let word = if excluded { &word[1..] } else { word };
            if let Some(ext) = word
                .strip_prefix("*.")
                .filter(|ext| !ext.is_empty() && !ext.contains(['*', '?', '{', '}', '/']))
            {
                let suffix = format!(".{}", ext.to_lowercase());
                if excluded {
                    search.filters.push(Filter::ExcludeExtension(suffix));
                } else {
                    search.extensions.push(suffix);
                }
            } else if word.contains(['*', '?'])
                || word
                    .split_once('{')
                    .is_some_and(|(_, tail)| tail.contains(','))
            {
                let glob = GlobBuilder::new(word)
                    .backslash_escape(false)
                    .build()
                    .ok()?;
                search
                    .filters
                    .push(Filter::Glob(glob.compile_matcher(), excluded));
            } else if excluded {
                let needle = word.to_lowercase();
                if needle.starts_with('/') || needle.ends_with('/') {
                    search.filters.push(Filter::ExcludeFolder(format!(
                        "/{}/",
                        needle.trim_matches('/')
                    )));
                } else {
                    search.filters.push(Filter::ExcludeWord(needle));
                }
            } else {
                search.fuzzy.push(word.to_lowercase());
            }
        }
        Some(search)
    }

    fn score(&self, path: &str) -> Option<usize> {
        let lower = path.to_lowercase();
        if !self.extensions.is_empty() && !self.extensions.iter().any(|ext| lower.ends_with(ext)) {
            return None;
        }
        for filter in &self.filters {
            let excluded = match filter {
                Filter::Glob(glob, negative) => glob.is_match(path) == *negative,
                Filter::ExcludeExtension(ext) => lower.ends_with(ext),
                Filter::ExcludeWord(needle) => lower.contains(needle),
                Filter::ExcludeFolder(needle) => format!("/{lower}").contains(needle),
            };
            if excluded {
                return None;
            }
        }
        self.fuzzy
            .iter()
            .map(|word| score_subsequence(&lower, word))
            .sum()
    }

    // shared/searchRanking.ts insertRankedSearchResult keeps only the best page in memory.
    pub(super) fn consider(&mut self, path: String, directory: bool) {
        let Some(score) = self.score(&path) else {
            return;
        };
        let candidate = (score, path, directory);
        if self.results.len() == LIMIT {
            self.truncated = true;
            if candidate >= self.results[LIMIT - 1] {
                return;
            }
            self.results.pop();
        }
        let index = self.results.partition_point(|entry| entry <= &candidate);
        self.results.insert(index, candidate);
    }

    pub(super) fn reply(self, incomplete: bool) -> Value {
        let entries: Vec<_> = self.results.into_iter().map(|(_, path, directory)| {
            json!({"path":path, "kind": if directory { "directory" } else { "file" }})
        }).collect();
        json!({"type":"project_files","entries":entries,"truncated":incomplete || self.truncated})
    }
}

// shared/searchRanking.ts PATH_QUERY_PREFIX_PATTERN leaves ".env" and ".github" intact.
fn strip_path_prefix(mut query: &str) -> &str {
    loop {
        query = query.trim_start_matches(['@', '/']);
        if query == "." || query == ".." {
            return "";
        }
        match query
            .strip_prefix("./")
            .or_else(|| query.strip_prefix("../"))
        {
            Some(rest) => query = rest,
            None => return query,
        }
    }
}

// scoreSubsequenceMatch uses UTF-16 positions, even for supplementary code points.
fn score_subsequence(value: &str, query: &str) -> Option<usize> {
    let mut chars = value.chars();
    let mut first = 0;
    let mut gaps = 0;
    for (index, wanted) in query.chars().enumerate() {
        loop {
            let ch = chars.next()?;
            if ch == wanted {
                break;
            }
            if index == 0 {
                first += ch.len_utf16();
            } else {
                gaps += ch.len_utf16();
            }
        }
    }
    let length = (first + gaps + chars.map(char::len_utf16).sum::<usize>()).min(64);
    // The span minus the query length is the sum of the internal gaps.
    Some(first * 2 + gaps * 3 + gaps + length)
}
