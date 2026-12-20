//! Builds structured cross-agent handoff prompts from transcript rows and workspace Git state.
use std::{fmt::Write, path::Path};

use super::{
    git,
    markdown::{Block, Run},
    transcript::Row,
};

const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024;
const MAX_HANDOFF_DIFF_BYTES: usize = 6 * 1024;
const MAX_FILES_LISTED: usize = 40;

fn render_runs(runs: &[Run]) -> String {
    let mut out = String::new();
    for run in runs {
        match run.style {
            Some("code") => {
                out.push('`');
                out.push_str(&run.text);
                out.push('`');
            }
            _ => out.push_str(&run.text),
        }
    }
    out
}

fn render_blocks(blocks: &[Block]) -> String {
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            Block::Text { runs } => parts.push(render_runs(runs)),
            Block::Heading { runs } => parts.push(format!("### {}", render_runs(runs))),
            Block::Quote { runs } => parts.push(format!("> {}", render_runs(runs))),
            Block::Item {
                runs,
                depth,
                marker,
            } => {
                let indent = "  ".repeat((*depth).min(3));
                parts.push(format!("{indent}{marker} {}", render_runs(runs)));
            }
            Block::Code { text, .. } => parts.push(format!("```\n{}\n```", text.trim_end())),
            Block::Table { rows } => {
                let lines: Vec<String> = rows.iter().map(|r| r.join(" | ")).collect();
                parts.push(lines.join("\n"));
            }
        }
    }
    parts.join("\n")
}

fn summarize_row(row: &Row) -> Option<String> {
    match row.kind() {
        "human" => {
            let text = row.text().trim();
            if text.is_empty() {
                None
            } else {
                Some(format!("**User:** {text}"))
            }
        }
        "assistant" => {
            let rendered = render_blocks(&row.blocks);
            let text = rendered.trim();
            if text.is_empty() {
                None
            } else {
                Some(format!("**Assistant:** {text}"))
            }
        }
        "tool" => {
            if !row.todos().is_empty() {
                let mut out = String::from("**Todos:**");
                for todo in row.todos() {
                    let mark = if todo.state == "done" { "x" } else { " " };
                    let _ = write!(&mut out, "\n- [{mark}] {}", todo.text);
                }
                return Some(out);
            }
            let tool = row.tool()?;
            // Skip noisy read/search steps unless they failed; preserve edits and commands.
            let failed = row.status() == Some("error");
            if !failed && matches!(tool.kind, "read" | "search") {
                return None;
            }
            let tag = if failed { "failed" } else { tool.kind };
            let target = if !tool.command.is_empty() {
                &tool.command
            } else if !tool.path.is_empty() {
                &tool.path
            } else if !tool.detail.is_empty() {
                &tool.detail
            } else {
                &tool.title
            };
            let mut line = format!("- [{tag}] {target}");
            if let (Some(a), Some(r)) = (tool.added, tool.removed) {
                let _ = write!(&mut line, " (+{a} -{r})");
            }
            Some(line)
        }
        _ => None,
    }
}

/// Keeps the most recent transcript entries within `max_bytes` so recent context wins.
fn summarize_transcript(rows: &[Row], max_bytes: usize) -> String {
    let entries: Vec<String> = rows.iter().filter_map(summarize_row).collect();
    if entries.is_empty() {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut total = 0usize;
    let mut omitted = false;
    for entry in entries.into_iter().rev() {
        let len = entry.len() + 2;
        if total + len > max_bytes && !kept.is_empty() {
            omitted = true;
            break;
        }
        if entry.len() > max_bytes {
            let mut end = max_bytes;
            while end > 0 && !entry.is_char_boundary(end) {
                end -= 1;
            }
            kept.push(format!("{}…", &entry[..end]));
            omitted = true;
            break;
        }
        total += len;
        kept.push(entry);
    }
    kept.reverse();
    if omitted {
        format!("(earlier turns omitted)\n\n{}", kept.join("\n\n"))
    } else {
        kept.join("\n\n")
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

pub(super) async fn build_prompt(
    source_agent: &str,
    workspace: &Path,
    rows: &[Row],
    note: Option<&str>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        &mut out,
        "[Handoff from {source_agent}]\nYou are continuing an active task in the same workspace: `{}`.\nAll uncommitted file edits and branch state from the previous session are already on disk.",
        workspace.display()
    );

    let status = git::status(workspace).await;
    if status.is_repo {
        let _ = writeln!(&mut out, "\n## Workspace Git State");
        if let Some(branch) = &status.branch {
            let wt = if status.is_worktree {
                " (isolated worktree)"
            } else {
                ""
            };
            let _ = writeln!(&mut out, "- Branch: `{branch}`{wt}");
        }
        if status.files.is_empty() {
            let _ = writeln!(&mut out, "- Working tree: clean");
        } else {
            let _ = writeln!(&mut out, "- Changed files ({}):", status.files.len());
            for file in status.files.iter().take(MAX_FILES_LISTED) {
                let _ = writeln!(
                    &mut out,
                    "  - `{}` `{}` (+{} -{})",
                    file.status, file.path, file.additions, file.deletions
                );
            }
            if status.files.len() > MAX_FILES_LISTED {
                let _ = writeln!(
                    &mut out,
                    "  - … and {} more files",
                    status.files.len() - MAX_FILES_LISTED
                );
            }
            if let Ok(diff_res) = git::diff(workspace, None).await {
                if !diff_res.diff.trim().is_empty() {
                    let (snippet, cut) = truncate_utf8(&diff_res.diff, MAX_HANDOFF_DIFF_BYTES);
                    let _ = writeln!(
                        &mut out,
                        "\n### Uncommitted Diff\n```diff\n{}\n```",
                        snippet.trim_end()
                    );
                    if cut || diff_res.truncated {
                        let _ = writeln!(
                            &mut out,
                            "(diff truncated; inspect workspace files for full context)"
                        );
                    }
                }
            }
        }
    }

    let summary = summarize_transcript(rows, MAX_TRANSCRIPT_BYTES);
    if !summary.is_empty() {
        let _ = writeln!(&mut out, "\n## Recent Conversation Context\n{summary}");
    }

    let _ = writeln!(&mut out, "\n## Next Instructions");
    match note.map(str::trim).filter(|s| !s.is_empty()) {
        Some(instruction) => {
            let _ = writeln!(&mut out, "{instruction}");
        }
        None => {
            let _ = writeln!(
                &mut out,
                "Review the handoff context and current workspace state above, then continue the task."
            );
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{
        git::tests::init_temp_repo,
        transcript::{Todo, ToolView, Transcript},
    };

    #[tokio::test]
    async fn handoff_prompt_includes_git_state_recent_transcript_and_user_note() {
        let repo = init_temp_repo().await;
        std::fs::write(repo.path().join("README.md"), "hello\nhandoff edit\n").unwrap();

        let mut transcript = Transcript::default();
        transcript.said("Add a greeting line to README");
        transcript.thought("Internal reasoning that should be omitted");
        transcript.used(
            ToolView {
                kind: "read",
                title: "Read".into(),
                path: "README.md".into(),
                ..ToolView::default()
            },
            Vec::new(),
            None,
        );
        transcript.used(
            ToolView {
                kind: "edit",
                title: "Edit".into(),
                path: "README.md".into(),
                added: Some(1),
                removed: Some(0),
                ..ToolView::default()
            },
            Vec::new(),
            None,
        );
        transcript.used(
            ToolView::default(),
            vec![
                Todo {
                    text: "Edit README".into(),
                    state: "done",
                },
                Todo {
                    text: "Run tests".into(),
                    state: "pending",
                },
            ],
            None,
        );
        transcript.wrote("Updated `README.md` with the greeting line.");

        let prompt = build_prompt(
            "Claude Code",
            repo.path(),
            transcript.rows(),
            Some("Now write tests and verify."),
        )
        .await;

        assert!(prompt.contains("[Handoff from Claude Code]"));
        assert!(prompt.contains("Branch: `main`"));
        assert!(prompt.contains("`M` `README.md`"));
        assert!(prompt.contains("+handoff edit"));
        assert!(prompt.contains("**User:** Add a greeting line to README"));
        assert!(prompt.contains("**Assistant:** Updated `README.md` with the greeting line."));
        assert!(prompt.contains("- [edit] README.md (+1 -0)"));
        assert!(prompt.contains("- [x] Edit README"));
        assert!(prompt.contains("- [ ] Run tests"));
        assert!(!prompt.contains("Internal reasoning"));
        assert!(!prompt.contains("- [read]"));
        assert!(prompt.contains("Now write tests and verify."));
    }

    #[tokio::test]
    async fn handoff_prompt_handles_non_git_workspace_and_truncates_old_turns() {
        let dir = tempfile::tempdir().unwrap();
        let mut transcript = Transcript::default();
        transcript.said(&"old-context ".repeat(900));
        transcript.said("latest crucial requirement");

        let prompt = build_prompt("Codex", dir.path(), transcript.rows(), None).await;
        assert!(!prompt.contains("## Workspace Git State"));
        assert!(prompt.contains("latest crucial requirement"));
        assert!(prompt.contains("(earlier turns omitted)"));
    }
}
