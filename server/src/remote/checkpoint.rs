//! Captures and restores per-turn workspace snapshots using private Git shadow refs.
use std::path::{Path, PathBuf};

use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::{Error, Result};

use super::git::{repo_root, run_git, run_git_checked, MAX_DIFF_BYTES};

const REF_PREFIX: &str = "refs/byok-cp";
const MAX_PROMPT_CHARS: usize = 240;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TurnCheckpoint {
    pub id: String,
    pub seq: u32,
    pub prompt: String,
    pub before_ref: String,
    pub after_ref: Option<String>,
    pub files_changed: usize,
    pub additions: usize,
    pub deletions: usize,
    pub created_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_ms: Option<i64>,
    #[serde(skip)]
    pub cursor: Option<CursorBoundary>,
}

/// The host turn id selects a branch; both visible turns and provider roots must agree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CursorBoundary {
    pub turn_id: String,
    pub before: Option<CursorHistory>,
    pub after: Option<CursorHistory>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CursorHistory {
    pub turns: usize,
    pub digest: [u8; 32],
}

impl CursorHistory {
    pub fn of(
        state: &crate::cursor::protocol::proto::agent::v1::ConversationStateStructure,
    ) -> Self {
        let mut hash = Sha256::new();
        for ids in [&state.turns, &state.root_prompt_messages_json] {
            hash.update((ids.len() as u64).to_le_bytes());
            for id in ids {
                hash.update((id.len() as u64).to_le_bytes());
                hash.update(id);
            }
        }
        Self {
            turns: state.turns.len(),
            digest: hash.finalize().into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RevertTarget {
    Before,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct TurnDiffResult {
    pub id: String,
    pub diff: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RefMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<CursorBoundary>,
    id: String,
    seq: u32,
    phase: String,
    prompt: String,
    created_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files_changed: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    additions: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deletions: Option<usize>,
}

fn session_slug(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn ref_name(session_id: &str, seq: u32, phase: &str) -> String {
    format!("{REF_PREFIX}/{}/{seq:06}-{phase}", session_slug(session_id))
}

pub(super) fn truncate_prompt(prompt: &str) -> String {
    let trimmed = prompt.trim();
    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= MAX_PROMPT_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

async fn run_git_env(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
        .await
        .map_err(|error| Error::Config(format!("git checkpoint command failed to spawn: {error}")))
}

async fn run_git_env_checked(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String> {
    let out = run_git_env(dir, args, envs).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(Error::Config(format!(
            "git {} failed: {detail}",
            args.first().copied().unwrap_or_default()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Removes a throwaway `GIT_INDEX_FILE` when dropped.
struct TempIndex(PathBuf);

impl TempIndex {
    fn new() -> Self {
        let name = format!("byok-git-idx-{}", uuid::Uuid::new_v4().simple());
        Self(std::env::temp_dir().join(name))
    }

    fn as_str(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Captures the entire non-ignored working tree into a Git tree SHA using a throwaway index.
async fn snapshot_tree(root: &Path) -> Result<String> {
    let temp = TempIndex::new();
    let index_str = temp.as_str();
    let envs = [("GIT_INDEX_FILE", index_str.as_str())];

    run_git_env_checked(root, &["-c", "core.autocrlf=false", "add", "-A"], &envs).await?;
    let tree = run_git_env_checked(root, &["write-tree"], &envs).await?;
    Ok(tree.trim().to_owned())
}

async fn write_shadow_commit(root: &Path, tree: &str, meta: &RefMeta) -> Result<String> {
    let msg = serde_json::to_string(meta)
        .map_err(|error| Error::Config(format!("serialize checkpoint metadata: {error}")))?;
    let envs = [
        ("GIT_AUTHOR_NAME", "QueryOne BYOK"),
        ("GIT_AUTHOR_EMAIL", "checkpoint@byok.local"),
        ("GIT_COMMITTER_NAME", "QueryOne BYOK"),
        ("GIT_COMMITTER_EMAIL", "checkpoint@byok.local"),
    ];
    let commit = run_git_env_checked(root, &["commit-tree", tree, "-m", &msg], &envs).await?;
    Ok(commit.trim().to_owned())
}

async fn next_seq(root: &Path, session_id: &str) -> u32 {
    let prefix = format!("{REF_PREFIX}/{}/", session_slug(session_id));
    let Ok(out) = run_git_checked(root, &["for-each-ref", "--format=%(refname)", &prefix]).await
    else {
        return 1;
    };
    let mut max_seq = 0u32;
    for line in out.lines() {
        if let Some(tail) = line.strip_prefix(&prefix) {
            if let Some(num_str) = tail.split('-').next() {
                if let Ok(n) = num_str.parse::<u32>() {
                    max_seq = max_seq.max(n);
                }
            }
        }
    }
    max_seq.saturating_add(1)
}

async fn diff_stats(root: &Path, from_ref: &str, to_ref: &str) -> (usize, usize, usize) {
    let Ok(out) = run_git_checked(root, &["diff", "--numstat", from_ref, to_ref]).await else {
        return (0, 0, 0);
    };
    let mut files = 0usize;
    let mut additions = 0usize;
    let mut deletions = 0usize;
    for line in out.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(add_s) = parts.next() else { continue };
        let Some(del_s) = parts.next() else { continue };
        if parts.next().is_none() {
            continue;
        }
        files += 1;
        additions += add_s.parse::<usize>().unwrap_or(0);
        deletions += del_s.parse::<usize>().unwrap_or(0);
    }
    (files, additions, deletions)
}

fn truncate_utf8(s: String, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_owned(), true)
}

/// Captures just the working tree SHA before a new session has an ID yet.
pub(super) async fn capture_tree_baseline(workspace: &Path) -> Result<Option<(PathBuf, String)>> {
    let Some(root) = repo_root(workspace).await else {
        return Ok(None);
    };
    let tree = snapshot_tree(&root).await?;
    Ok(Some((root, tree)))
}

/// Persists a previously captured tree SHA as a `before` checkpoint for `session_id`.
pub(super) async fn commit_baseline(
    root: &Path,
    tree: &str,
    session_id: &str,
    prompt: &str,
) -> Result<TurnCheckpoint> {
    let seq = next_seq(root, session_id).await;
    let id = format!("cp-{seq}");
    let created_ms = now_ms();
    let prompt_clean = truncate_prompt(prompt);
    let meta = RefMeta {
        cursor: None,
        id: id.clone(),
        seq,
        phase: "before".into(),
        prompt: prompt_clean.clone(),
        created_ms,
        completed_ms: None,
        files_changed: None,
        additions: None,
        deletions: None,
    };
    let commit = write_shadow_commit(root, tree, &meta).await?;
    let rname = ref_name(session_id, seq, "before");
    run_git_checked(root, &["update-ref", &rname, &commit]).await?;

    Ok(TurnCheckpoint {
        cursor: None,
        id,
        seq,
        prompt: prompt_clean,
        before_ref: rname,
        after_ref: None,
        files_changed: 0,
        additions: 0,
        deletions: 0,
        created_ms,
        completed_ms: None,
    })
}

/// Captures a baseline snapshot before a turn starts. Returns `Ok(None)` outside a Git repo.
pub(super) async fn capture_before(
    workspace: &Path,
    session_id: &str,
    prompt: &str,
) -> Result<Option<TurnCheckpoint>> {
    let Some((root, tree)) = capture_tree_baseline(workspace).await? else {
        return Ok(None);
    };
    Ok(Some(
        commit_baseline(&root, &tree, session_id, prompt).await?,
    ))
}

/// Captures the post-turn snapshot and computes file change stats against `before`.
pub(super) async fn capture_after(
    workspace: &Path,
    session_id: &str,
    mut baseline: TurnCheckpoint,
) -> Result<TurnCheckpoint> {
    let root = repo_root(workspace)
        .await
        .ok_or_else(|| Error::Config("workspace is not a git repository".into()))?;
    let tree = snapshot_tree(&root).await?;
    let (files_changed, additions, deletions) =
        diff_stats(&root, &baseline.before_ref, &tree).await;
    let meta = RefMeta {
        cursor: baseline.cursor.clone(),
        id: baseline.id.clone(),
        seq: baseline.seq,
        phase: "after".into(),
        prompt: baseline.prompt.clone(),
        created_ms: baseline.created_ms,
        completed_ms: Some(now_ms().max(baseline.created_ms)),
        files_changed: Some(files_changed),
        additions: Some(additions),
        deletions: Some(deletions),
    };
    let commit = write_shadow_commit(&root, &tree, &meta).await?;
    let rname = ref_name(session_id, baseline.seq, "after");
    run_git_checked(&root, &["update-ref", &rname, &commit]).await?;

    baseline.after_ref = Some(rname);
    baseline.completed_ms = meta.completed_ms;
    baseline.files_changed = files_changed;
    baseline.additions = additions;
    baseline.deletions = deletions;
    Ok(baseline)
}

#[cfg(test)]
pub(super) mod test_hook {
    use parking_lot::Mutex;
    use std::sync::{Arc, OnceLock};
    use tokio::sync::Notify;

    use std::path::{Path, PathBuf};

    type GatePair = (PathBuf, Arc<Notify>, Arc<Notify>);
    static GATE: OnceLock<Mutex<Option<GatePair>>> = OnceLock::new();

    pub(crate) struct PauseGuard;

    impl Drop for PauseGuard {
        fn drop(&mut self) {
            *GATE.get_or_init(Default::default).lock() = None;
        }
    }

    pub(crate) fn arm(workspace: &Path) -> (Arc<Notify>, Arc<Notify>, PauseGuard) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *GATE.get_or_init(Default::default).lock() =
            Some((workspace.to_owned(), entered.clone(), release.clone()));
        (entered, release, PauseGuard)
    }

    pub(super) async fn wait_if_armed(workspace: &Path) {
        // A parallel revert in another repository must never consume this release.
        let pair = GATE.get_or_init(Default::default).lock().clone();
        if let Some((_, entered, release)) = pair.filter(|(path, _, _)| path == workspace) {
            entered.notify_one();
            release.notified().await;
        }
    }
}

async fn load_refs(root: &Path, session_id: &str) -> Vec<(TurnCheckpoint, bool)> {
    let prefix = format!("{REF_PREFIX}/{}/", session_slug(session_id));
    let Ok(out) = run_git_checked(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)\t%(contents:lines=1)",
            &prefix,
        ],
    )
    .await
    else {
        return Vec::new();
    };

    let mut by_seq: std::collections::BTreeMap<u32, (TurnCheckpoint, bool)> =
        std::collections::BTreeMap::new();
    for line in out.lines() {
        let Some((rname, body)) = line.split_once('\t') else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<RefMeta>(body) else {
            continue;
        };
        let (entry, has_cached_stats) = by_seq.entry(meta.seq).or_insert_with(|| {
            (
                TurnCheckpoint {
                    cursor: meta.cursor.clone(),
                    id: meta.id.clone(),
                    seq: meta.seq,
                    prompt: meta.prompt.clone(),
                    before_ref: String::new(),
                    after_ref: None,
                    files_changed: 0,
                    additions: 0,
                    deletions: 0,
                    created_ms: meta.created_ms,
                    completed_ms: None,
                },
                false,
            )
        });
        if meta.phase == "before" {
            entry.before_ref = rname.to_owned();
        } else if meta.phase == "after" {
            entry.cursor = meta.cursor;
            entry.after_ref = Some(rname.to_owned());
            entry.completed_ms = meta.completed_ms;
            if let (Some(files), Some(add), Some(del)) =
                (meta.files_changed, meta.additions, meta.deletions)
            {
                entry.files_changed = files;
                entry.additions = add;
                entry.deletions = del;
                *has_cached_stats = true;
            }
        }
    }

    by_seq
        .into_values()
        .filter(|(cp, _)| !cp.before_ref.is_empty())
        .collect()
}

/// Lists all recorded checkpoints for `session_id` directly from Git shadow refs.
pub(super) async fn list(workspace: &Path, session_id: &str) -> Vec<TurnCheckpoint> {
    #[cfg(test)]
    test_hook::wait_if_armed(workspace).await;
    let Some(root) = repo_root(workspace).await else {
        return Vec::new();
    };
    let entries = load_refs(&root, session_id).await;
    let mut items: Vec<TurnCheckpoint> = Vec::with_capacity(entries.len());
    let mut pending_stats = Vec::new();
    for (idx, (cp, has_cached_stats)) in entries.into_iter().enumerate() {
        if !has_cached_stats {
            if let Some(after) = cp.after_ref.clone() {
                pending_stats.push((idx, cp.before_ref.clone(), after));
            }
        }
        items.push(cp);
    }
    if !pending_stats.is_empty() {
        let computed: Vec<_> =
            stream::iter(pending_stats.into_iter().map(|(idx, before, after)| {
                let root = root.clone();
                async move { (idx, diff_stats(&root, &before, &after).await) }
            }))
            .buffer_unordered(8)
            .collect()
            .await;
        for (idx, (files, add, del)) in computed {
            items[idx].files_changed = files;
            items[idx].additions = add;
            items[idx].deletions = del;
        }
    }
    items
}

pub(super) async fn diff_turn(
    workspace: &Path,
    session_id: &str,
    checkpoint_id: &str,
) -> Result<TurnDiffResult> {
    let root = repo_root(workspace)
        .await
        .ok_or_else(|| Error::Config("workspace is not a git repository".into()))?;
    let cp = load_refs(&root, session_id)
        .await
        .into_iter()
        .map(|(cp, _)| cp)
        .find(|item| item.id == checkpoint_id)
        .ok_or_else(|| Error::Config(format!("checkpoint not found: {checkpoint_id}")))?;

    let raw = if let Some(after_ref) = cp.after_ref.as_deref() {
        run_git_checked(&root, &["diff", &cp.before_ref, after_ref]).await?
    } else {
        let current_tree = snapshot_tree(&root).await?;
        run_git_checked(&root, &["diff", &cp.before_ref, &current_tree]).await?
    };
    let (diff, truncated) = truncate_utf8(raw, MAX_DIFF_BYTES);
    Ok(TurnDiffResult {
        id: cp.id,
        diff,
        truncated,
    })
}

pub(super) async fn copy_prefix(
    workspace: &Path,
    destination: &str,
    retained: &[TurnCheckpoint],
) -> Result<()> {
    for cp in retained {
        let after = cp.after_ref.as_deref().ok_or_else(|| {
            Error::Config(format!(
                "cannot branch from unfinished checkpoint: {}",
                cp.id
            ))
        })?;
        for (phase, source) in [("before", cp.before_ref.as_str()), ("after", after)] {
            let dest = ref_name(destination, cp.seq, phase);
            run_git_checked(workspace, &["update-ref", &dest, source, ""]).await?;
        }
    }
    Ok(())
}

fn position_ref(id: &str) -> String {
    format!("refs/byok-position/{}", session_slug(id))
}

pub(super) async fn position(workspace: &Path, id: &str) -> Result<Option<(u32, RevertTarget)>> {
    let Some(root) = repo_root(workspace).await else {
        return Ok(None);
    };
    let current = run_git_checked(
        &root,
        &[
            "for-each-ref",
            "--format=%(contents:lines=1)",
            &position_ref(id),
        ],
    )
    .await?;
    if current.trim().is_empty() {
        return Ok(None);
    }
    let meta: RefMeta = serde_json::from_str(current.trim())?;
    let target = match meta.phase.as_str() {
        "after" => RevertTarget::After,
        "before" => RevertTarget::Before,
        _ => return Err(Error::Config("invalid checkpoint position".into())),
    };
    Ok(Some((meta.seq, target)))
}

/// Merge each turn separately: changes made between turns do not belong to the agent.
pub(super) async fn restore(
    workspace: &Path,
    session_id: &str,
    checkpoint_id: &str,
    target: RevertTarget,
) -> Result<TurnCheckpoint> {
    let root = repo_root(workspace)
        .await
        .ok_or_else(|| Error::Config("workspace is not a git repository".into()))?;
    let items = load_refs(&root, session_id).await;
    let locate = |seq, phase| {
        items
            .iter()
            .position(|(cp, _)| cp.seq == seq)
            .map(|i| i + usize::from(phase == RevertTarget::After))
            .ok_or_else(|| Error::Config(format!("missing checkpoint boundary: {seq}")))
    };
    let cp = items
        .iter()
        .map(|(cp, _)| cp)
        .find(|cp| cp.id == checkpoint_id)
        .ok_or_else(|| Error::Config(format!("checkpoint not found: {checkpoint_id}")))?;
    let target_ref = match target {
        RevertTarget::Before => &cp.before_ref,
        RevertTarget::After => cp.after_ref.as_ref().ok_or_else(|| {
            Error::Config(format!("checkpoint has no after state: {checkpoint_id}"))
        })?,
    };
    let start = match position(&root, session_id).await? {
        Some((seq, phase)) => locate(seq, phase)?,
        None => items.len(),
    };
    let end = locate(cp.seq, target)?;
    let initial = snapshot_tree(&root).await?;
    let mut tree = initial.clone();
    let mut index = start;
    while index != end {
        let next = if index > end { index - 1 } else { index + 1 };
        let turn = &items[index.min(next)].0;
        let after = turn.after_ref.as_ref().ok_or_else(|| {
            Error::Config(format!("cannot revert unfinished checkpoint: {}", turn.id))
        })?;
        let (base, desired) = if index > end {
            (after, &turn.before_ref)
        } else {
            (&turn.before_ref, after)
        };
        let temp = TempIndex::new();
        let path = temp.as_str();
        let envs = [("GIT_INDEX_FILE", path.as_str())];
        // --aggressive resolves one-sided deletes, but keeps edit/delete conflicts unmerged.
        run_git_env_checked(
            &root,
            &[
                "read-tree",
                "-i",
                "-m",
                "--aggressive",
                base,
                &tree,
                desired,
            ],
            &envs,
        )
        .await?;
        tree = run_git_env_checked(&root, &["write-tree"], &envs)
            .await
            .map_err(|_| {
                Error::Config(format!(
                    "workspace edits conflict with checkpoint: {}",
                    turn.id
                ))
            })?
            .trim()
            .to_owned();
        index = next;
    }
    // One binary-safe patch validates the complete change before Git writes any files.
    apply_trees(&root, &initial, &tree).await?;
    if let Err(error) = run_git_checked(
        &root,
        &["update-ref", &position_ref(session_id), target_ref],
    )
    .await
    {
        apply_trees(&root, &tree, &initial).await?;
        return Err(error);
    }
    Ok(cp.clone())
}

async fn apply_trees(root: &Path, from: &str, to: &str) -> Result<()> {
    if from == to {
        return Ok(());
    }
    let diff = run_git(
        root,
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-renames",
            "--no-textconv",
            from,
            to,
        ],
    )
    .await?;
    if !diff.status.success() || diff.stdout.is_empty() {
        return Err(Error::Config("failed to generate checkpoint patch".into()));
    }
    let patch = tempfile::NamedTempFile::new()?;
    tokio::fs::write(patch.path(), diff.stdout).await?;
    run_git_checked(
        root,
        &[
            "-c",
            "core.autocrlf=false",
            "apply",
            "--whitespace=nowarn",
            &patch.path().to_string_lossy(),
        ],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::git::tests::init_temp_repo;

    #[tokio::test]
    async fn a_partial_turn_has_no_end_time_and_a_finished_turn_keeps_it_after_reopening() {
        let repo = init_temp_repo().await;
        let before = capture_before(repo.path(), "codex:restart", "turn")
            .await
            .unwrap()
            .unwrap();
        let partial = list(repo.path(), "codex:restart").await;
        assert!(serde_json::to_value(&partial[0])
            .unwrap()
            .get("completedMs")
            .is_none());
        let after = capture_after(repo.path(), "codex:restart", before)
            .await
            .unwrap();
        let finished = serde_json::to_value(&after).unwrap();
        assert!(finished["completedMs"]
            .as_i64()
            .is_some_and(|ms| ms >= after.created_ms));
        let reopened = list(repo.path(), "codex:restart").await;
        assert_eq!(reopened, [after]);
    }

    #[tokio::test]
    async fn capture_list_diff_and_restore_roundtrip_without_polluting_git_log() {
        let repo = init_temp_repo().await;
        std::fs::write(repo.path().join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(repo.path().join("ignored.log"), "keep me\n").unwrap();
        std::fs::write(repo.path().join("delete-me.txt"), "original\n").unwrap();
        run_git_checked(repo.path(), &["add", "-A"]).await.unwrap();
        run_git_checked(repo.path(), &["commit", "-m", "add fixture"])
            .await
            .unwrap();

        let head_before = run_git_checked(repo.path(), &["rev-parse", "HEAD"])
            .await
            .unwrap();

        // Turn 1: capture before, make mixed edits (modify, delete, create untracked), capture after.
        let before = capture_before(repo.path(), "claude:s1", "refactor readme")
            .await
            .unwrap()
            .expect("should capture inside git repo");
        std::fs::write(repo.path().join("README.md"), "hello\nfrom agent\n").unwrap();
        std::fs::remove_file(repo.path().join("delete-me.txt")).unwrap();
        std::fs::create_dir_all(repo.path().join("nested")).unwrap();
        std::fs::write(repo.path().join("nested/created.rs"), "pub fn x() {}\n").unwrap();

        let after = capture_after(repo.path(), "claude:s1", before)
            .await
            .unwrap();
        assert_eq!(after.seq, 1);
        assert_eq!(after.files_changed, 3);
        assert!(after.additions >= 2);
        assert!(after.deletions >= 1);

        // HEAD and git log are completely untouched.
        let head_after = run_git_checked(repo.path(), &["rev-parse", "HEAD"])
            .await
            .unwrap();
        assert_eq!(head_before, head_after);

        // Listing reads straight from Git refs (survives process restart).
        let listed = list(repo.path(), "claude:s1").await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "cp-1");
        assert_eq!(listed[0].prompt, "refactor readme");
        assert_eq!(listed[0].files_changed, 3);

        // Turn diff reflects exact modifications.
        let turn_diff = diff_turn(repo.path(), "claude:s1", "cp-1").await.unwrap();
        assert!(turn_diff.diff.contains("+from agent"));
        assert!(turn_diff.diff.contains("+pub fn x() {}"));
        assert!(turn_diff.diff.contains("-original"));

        // Restore to before turn 1: modified reverted, deleted recreated, untracked removed, ignored kept.
        restore(repo.path(), "claude:s1", "cp-1", RevertTarget::Before)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.path().join("README.md")).unwrap(),
            "hello\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("delete-me.txt")).unwrap(),
            "original\n"
        );
        assert!(!repo.path().join("nested/created.rs").exists());
        assert!(!repo.path().join("nested").exists());
        assert_eq!(
            std::fs::read_to_string(repo.path().join("ignored.log")).unwrap(),
            "keep me\n"
        );

        // Can also restore forward to `after` state.
        restore(repo.path(), "claude:s1", "cp-1", RevertTarget::After)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.path().join("README.md")).unwrap(),
            "hello\nfrom agent\n"
        );
        assert!(repo.path().join("nested/created.rs").exists());
    }

    #[tokio::test]
    async fn revert_preserves_unrelated_edits_between_turns_new_files_and_staging() {
        let repo = init_temp_repo().await;
        let root = repo.path();
        let first = capture_before(root, "one", "first").await.unwrap().unwrap();
        std::fs::write(root.join("README.md"), "changed").unwrap();
        capture_after(root, "one", first).await.unwrap();
        std::fs::write(root.join("mine"), "staged").unwrap();
        run_git_checked(root, &["add", "mine"]).await.unwrap();
        let second = capture_before(root, "one", "second")
            .await
            .unwrap()
            .unwrap();
        std::fs::rename(root.join("README.md"), root.join("renamed")).unwrap();
        capture_after(root, "one", second).await.unwrap();
        std::fs::write(root.join("mine"), "unstaged").unwrap();
        std::fs::write(root.join("new"), "later").unwrap();
        restore(root, "one", "cp-1", RevertTarget::Before)
            .await
            .unwrap();
        assert!(!root.join("renamed").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("README.md")).unwrap(),
            "hello\n"
        );
        assert_eq!(std::fs::read_to_string(root.join("new")).unwrap(), "later");
        assert_eq!(
            std::fs::read_to_string(root.join("mine")).unwrap(),
            "unstaged"
        );
        assert_eq!(
            run_git_checked(root, &["show", ":mine"]).await.unwrap(),
            "staged"
        );
    }

    #[tokio::test]
    async fn revert_refuses_conflicting_changes_without_removing_other_files() {
        let repo = init_temp_repo().await;
        let root = repo.path();
        let first = capture_before(root, "one", "first").await.unwrap().unwrap();
        std::fs::write(root.join("README.md"), "agent").unwrap();
        std::fs::write(root.join("added"), "agent").unwrap();
        capture_after(root, "one", first).await.unwrap();
        std::fs::write(root.join("README.md"), "mine").unwrap();
        assert!(restore(root, "one", "cp-1", RevertTarget::Before)
            .await
            .is_err());
        assert_eq!(
            std::fs::read_to_string(root.join("README.md")).unwrap(),
            "mine"
        );
        assert!(root.join("added").exists());
    }

    #[tokio::test]
    async fn capture_outside_git_repo_returns_none_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        assert!(capture_before(dir.path(), "codex:t1", "hi")
            .await
            .unwrap()
            .is_none());
        assert!(list(dir.path(), "codex:t1").await.is_empty());
    }
}
