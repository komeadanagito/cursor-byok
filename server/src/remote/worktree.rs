//! Creates and removes isolated Git worktrees for remote agent sessions.
use std::path::{Path, PathBuf};

use serde::Serialize;
use uuid::Uuid;

use crate::{Error, Result};

use super::git::{is_linked_worktree, repo_root, run_git_checked};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorktreeInfo {
    pub path: String,
    pub branch: String,
    pub repo_root: String,
}

/// Resolves the primary repository root even when `workspace` is already a linked worktree.
async fn primary_repo_root(workspace: &Path) -> Result<PathBuf> {
    let top = repo_root(workspace)
        .await
        .ok_or_else(|| Error::Config("workspace is not a git repository".into()))?;
    if !is_linked_worktree(&top).await {
        return Ok(top);
    }
    let common = run_git_checked(&top, &["rev-parse", "--git-common-dir"]).await?;
    let common_path = PathBuf::from(common.trim());
    let full = if common_path.is_absolute() {
        common_path
    } else {
        top.join(common_path)
    };
    let canonical = std::fs::canonicalize(&full).unwrap_or(full);
    canonical
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| Error::Config("cannot resolve primary repository root".into()))
}

pub(super) fn sanitize_branch_name(raw: Option<&str>) -> String {
    let fallback = || format!("byok/{}", &Uuid::new_v4().simple().to_string()[..8]);
    let Some(input) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback();
    };
    let mut cleaned = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.chars() {
        let valid = ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '/');
        if valid {
            cleaned.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            cleaned.push('-');
            prev_dash = true;
        }
    }
    let trimmed = cleaned.trim_matches(|c| matches!(c, '-' | '/' | '.'));
    if trimmed.is_empty() || trimmed.contains("..") {
        fallback()
    } else {
        trimmed.to_owned()
    }
}

fn worktree_dir_for(primary_root: &Path, branch: &str) -> Result<PathBuf> {
    let parent = primary_root
        .parent()
        .ok_or_else(|| Error::Config("repository root has no parent directory".into()))?;
    let repo_name = primary_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo");
    let slug = branch.replace('/', "-");
    let base = parent.join(".byok-worktrees");
    let candidate = base.join(format!("{repo_name}-{slug}"));
    if !candidate.exists() {
        return Ok(candidate);
    }
    let suffix = &Uuid::new_v4().simple().to_string()[..6];
    Ok(base.join(format!("{repo_name}-{slug}-{suffix}")))
}

pub(super) async fn create(workspace: &Path, branch: Option<&str>) -> Result<WorktreeInfo> {
    let primary = primary_repo_root(workspace).await?;
    let branch_name = sanitize_branch_name(branch);
    let target = worktree_dir_for(&primary, &branch_name)?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Config(format!(
                "create worktrees directory {}: {error}",
                parent.display()
            ))
        })?;
    }
    let target_str = target.to_string_lossy().into_owned();
    run_git_checked(
        &primary,
        &["worktree", "add", "-b", &branch_name, &target_str],
    )
    .await?;

    Ok(WorktreeInfo {
        path: target_str,
        branch: branch_name,
        repo_root: primary.to_string_lossy().into_owned(),
    })
}

pub(super) async fn remove(worktree_path: &Path, force: bool) -> Result<()> {
    if !is_linked_worktree(worktree_path).await {
        return Err(Error::Config(
            "refusing to remove primary repository checkout; not a linked worktree".into(),
        ));
    }
    let primary = primary_repo_root(worktree_path).await?;
    let target_str = worktree_path.to_string_lossy().into_owned();
    let args: Vec<&str> = if force {
        vec!["worktree", "remove", "--force", &target_str]
    } else {
        vec!["worktree", "remove", &target_str]
    };
    run_git_checked(&primary, &args).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::git::{status, tests::init_temp_repo};

    #[test]
    fn sanitize_branch_name_cleans_unsafe_characters() {
        assert_eq!(
            sanitize_branch_name(Some("feat/my feature")),
            "feat/my-feature"
        );
        assert_eq!(sanitize_branch_name(Some("  fix..bug  ")), "fix-bug");
        let generated = sanitize_branch_name(Some("   "));
        assert!(generated.starts_with("byok/"));
    }

    #[tokio::test]
    async fn create_and_remove_isolated_worktree_without_touching_primary() {
        let repo = init_temp_repo().await;
        let info = create(repo.path(), Some("feat/remote-wt")).await.unwrap();
        let wt_path = PathBuf::from(&info.path);
        assert!(wt_path.exists());
        assert_eq!(info.branch, "feat/remote-wt");

        let wt_status = status(&wt_path).await;
        assert!(wt_status.is_repo);
        assert!(wt_status.is_worktree);
        assert_eq!(wt_status.branch.as_deref(), Some("feat/remote-wt"));

        // Edits in worktree do not appear in primary repo.
        std::fs::write(wt_path.join("isolated.txt"), "only in worktree\n").unwrap();
        assert!(status(repo.path()).await.files.is_empty());

        // Refuses to remove the primary repository checkout.
        assert!(remove(repo.path(), true).await.is_err());

        // Refuses non-forced remove on dirty worktree, succeeds with force.
        assert!(remove(&wt_path, false).await.is_err());
        remove(&wt_path, true).await.unwrap();
        assert!(!wt_path.exists());
    }
}
