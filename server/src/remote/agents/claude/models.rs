//! Reads the official model choices reported by a prompt-free Claude Code initialization.
use super::*;

use std::{process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

impl ClaudeDriver {
    pub(in crate::remote::agents) async fn model_list(&self) -> Result<Vec<Value>> {
        self.official_models
            .get_or_try_init(|| async {
                let exe = resolve_executable("claude").ok_or_else(|| {
                    Error::Config(
                        "Claude Code model discovery requires the claude CLI on PATH".into(),
                    )
                })?;
                tokio::time::timeout(Duration::from_secs(3), probe(&exe))
                    .await
                    .map_err(|_| {
                        Error::Provider(
                            "Claude Code model discovery timed out after 3 seconds".into(),
                        )
                    })?
            })
            .await
            .cloned()
    }
}

async fn probe(exe: &Path) -> Result<Vec<Value>> {
    // T3 ClaudeProvider.probeClaudeCapabilities waits for initializationResult without
    // yielding a user message. Bare mode also excludes keychain, plugins and project hooks.
    let home = tempfile::tempdir()?;
    let mut cmd = build_command(
        exe,
        &[
            "--bare",
            "--print",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ],
        None,
    );
    let path = cmd
        .as_std()
        .get_envs()
        .find(|(key, _)| *key == "PATH")
        .and_then(|(_, value)| value.map(ToOwned::to_owned))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    cmd.env_clear()
        .env("PATH", path)
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("CLAUDE_CONFIG_DIR", home.path())
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .stderr(Stdio::null());
    #[cfg(windows)]
    if let Some(system) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", system);
    }
    let mut child = cmd.spawn().map_err(|err| {
        Error::Provider(format!(
            "Claude Code model discovery could not start: {err}"
        ))
    })?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let _child = ManagedChild::new(child);
    const INITIALIZE: &[u8] =
        br#"{"type":"control_request","request_id":"models","request":{"subtype":"initialize"}}
"#;
    stdin.write_all(INITIALIZE).await.map_err(|_| {
        Error::Provider("Claude Code exited before model discovery could initialize".into())
    })?;
    drop(stdin);
    let mut lines = BufReader::new(stdout.take(1024 * 1024)).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let response = &event["response"];
        if event["type"] != "control_response" || response["request_id"] != "models" {
            continue;
        }
        if response["subtype"] != "success" {
            return Err(Error::Provider(
                "Claude Code rejected model discovery initialization".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let models: Vec<_> = response["response"]["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| {
                let id = model["value"].as_str()?.trim();
                if id.is_empty() || id == "default" || !seen.insert(id) {
                    return None;
                }
                let label = model["displayName"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                Some(json!({"id":id,"label":label}))
            })
            .collect();
        if models.is_empty() {
            return Err(Error::Provider(
                "Claude Code initialization reported no selectable models".into(),
            ));
        }
        return Ok(models);
    }
    Err(Error::Provider("Claude Code did not report models. Model discovery requires a CLI supporting --bare and stream-json initialization".into()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn cli(home: &Path, output: &str) -> PathBuf {
        let path = home.join("claude");
        std::fs::write(&path,format!(r#"#!/bin/sh
set -eu
test "$HOME" = "$CLAUDE_CONFIG_DIR"
test "$HOME" -ef .
test -z "${{ANTHROPIC_API_KEY:-}}"
case "$*" in *--bare*--strict-mcp-config*) ;; *) exit 2;; esac
read -r line
case "$line" in *'"type":"control_request"'*'"request_id":"models"'*'"subtype":"initialize"'*) ;; *) exit 3;; esac
if read -r extra; then exit 4; fi
echo '{{"type":"control_response","response":{{"request_id":"other","subtype":"success","response":{{"models":[{{"value":"wrong"}}]}}}}}}'
echo '{output}'
"#)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[tokio::test]
    async fn initialization_lists_official_cli_ids_without_sending_a_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let exe = cli(
            dir.path(),
            r#"{"type":"control_response","response":{"request_id":"models","subtype":"success","response":{"models":[{"value":"default"},{"value":"family[1m]","displayName":"Long","resolvedModel":"wire-id"},{"value":"family[1m]"},{"value":"alternate"}]}}}"#,
        );
        let models = probe(&exe).await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["id"], "family[1m]");
        assert_eq!(models[0]["label"], "Long");
        assert_eq!(models[1]["label"], "alternate");
    }

    #[tokio::test]
    async fn unsupported_empty_or_rejected_initializations_are_not_empty_menus() {
        let dir = tempfile::tempdir().unwrap();
        for output in [
            "",
            r#"{"type":"control_response","response":{"request_id":"models","subtype":"error","error":"sensitive diagnostics"}}"#,
            r#"{"type":"control_response","response":{"request_id":"models","subtype":"success","response":{"models":[{"value":"default"}]}}}"#,
        ] {
            let err = probe(&cli(dir.path(), output))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("Claude Code") && !err.contains("sensitive diagnostics"));
        }
    }
}
