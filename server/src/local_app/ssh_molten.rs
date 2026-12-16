//! Configures local SSH RemoteForward blocks and remote login profiles for Molten SSH agents.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, Engine};
use tokio::{io::AsyncWriteExt, process::Command};

use crate::{Error, Result};

const SSH_BLOCK_PREFIX: &str = "# >>> cursor-byok molten-ssh: ";
const SSH_BLOCK_END_PREFIX: &str = "# <<< cursor-byok molten-ssh: ";
const SSH_BLOCK_SUFFIX: &str = " >>>";
const SSH_BLOCK_END_SUFFIX: &str = " <<<";

const REMOTE_BLOCK_START: &str = "# >>> cursor-byok molten-ssh >>>";
const REMOTE_BLOCK_END: &str = "# <<< cursor-byok molten-ssh <<<";

const SSH_SETUP_TIMEOUT: Duration = Duration::from_secs(25);
const SSH_REMOVE_TIMEOUT: Duration = Duration::from_secs(12);

/// Validates an SSH host alias so it cannot inject SSH flags or break config blocks.
pub fn validate_ssh_host(host: &str) -> Result<String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err(Error::Config("SSH host alias cannot be empty".into()));
    }
    if trimmed.starts_with('-') {
        return Err(Error::Config(format!(
            "SSH host alias cannot start with '-': {trimmed}"
        )));
    }
    if trimmed.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                ';' | '&' | '|' | '$' | '`' | '\'' | '"' | '\\' | '<' | '>'
            )
    }) {
        return Err(Error::Config(format!(
            "SSH host alias contains unsupported characters: {trimmed}"
        )));
    }
    Ok(trimmed.to_owned())
}

fn ssh_config_path() -> Result<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| Error::Config("cannot resolve user home directory".into()))?;
    Ok(home.join(".ssh").join("config"))
}

fn read_text_or_empty(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn write_text_atomic(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("cursor-byok.tmp");
    fs::write(&temp, content)?;
    fs::rename(temp, path)?;
    Ok(())
}

/// Inserts or updates our delimited `RemoteForward` block at the top of `~/.ssh/config`
/// so it is never shadowed by later `Match` directives and never overrides `HostName`/`User`.
pub fn upsert_ssh_config_content(
    content: &str,
    host: &str,
    remote_port: u16,
    local_port: u16,
) -> String {
    let (cleaned, _) = remove_ssh_config_content(content, host);
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let block = format!(
        "{SSH_BLOCK_PREFIX}{host}{SSH_BLOCK_SUFFIX}{eol}Host {host}{eol}    RemoteForward 127.0.0.1:{remote_port} 127.0.0.1:{local_port}{eol}{SSH_BLOCK_END_PREFIX}{host}{SSH_BLOCK_END_SUFFIX}{eol}"
    );
    let trimmed = cleaned.trim_start_matches(['\r', '\n']);
    if trimmed.is_empty() {
        block
    } else {
        format!("{block}{eol}{trimmed}")
    }
}

/// Removes only the managed Molten SSH block for `host`, leaving all other config intact.
pub fn remove_ssh_config_content(content: &str, host: &str) -> (String, bool) {
    let target = host.trim();
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut output: Vec<&str> = Vec::new();
    let mut skipping = false;
    let mut removed = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if !skipping {
            if let Some(found) = parse_block_start_host(trimmed) {
                if found.eq_ignore_ascii_case(target) {
                    skipping = true;
                    removed = true;
                    continue;
                }
            }
            output.push(line);
        } else if let Some(found) = parse_block_end_host(trimmed) {
            if found.eq_ignore_ascii_case(target) {
                skipping = false;
            }
        }
    }

    if !removed {
        return (content.to_owned(), false);
    }

    // Collapse duplicate leading/adjacent blank lines left behind by removal.
    let mut joined = output.join(eol);
    while joined.starts_with(eol) {
        joined = joined[eol.len()..].to_owned();
    }
    if !joined.is_empty() && !joined.ends_with(eol) {
        joined.push_str(eol);
    }
    (joined, true)
}

pub fn list_managed_hosts_from_content(content: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut hosts = Vec::new();
    for line in content.lines() {
        if let Some(host) = parse_block_start_host(line.trim()) {
            if seen.insert(host.to_ascii_lowercase()) {
                hosts.push(host.to_owned());
            }
        }
    }
    hosts.sort();
    hosts
}

fn parse_block_start_host(line: &str) -> Option<&str> {
    line.strip_prefix(SSH_BLOCK_PREFIX)?
        .strip_suffix(SSH_BLOCK_SUFFIX)
        .map(str::trim)
        .filter(|host| !host.is_empty())
}

fn parse_block_end_host(line: &str) -> Option<&str> {
    line.strip_prefix(SSH_BLOCK_END_PREFIX)?
        .strip_suffix(SSH_BLOCK_END_SUFFIX)
        .map(str::trim)
        .filter(|host| !host.is_empty())
}

pub fn list_managed_hosts() -> Vec<String> {
    let Ok(path) = ssh_config_path() else {
        return Vec::new();
    };
    let Ok(content) = read_text_or_empty(&path) else {
        return Vec::new();
    };
    list_managed_hosts_from_content(&content)
}

pub fn upsert_local_ssh_config(host: &str, remote_port: u16, local_port: u16) -> Result<()> {
    let host = validate_ssh_host(host)?;
    if remote_port < 1024 || local_port == 0 {
        return Err(Error::Config(format!(
            "invalid Molten SSH tunnel ports: remote={remote_port}, local={local_port}"
        )));
    }
    let path = ssh_config_path()?;
    let existing = read_text_or_empty(&path)?;
    let updated = upsert_ssh_config_content(&existing, &host, remote_port, local_port);
    if updated != existing {
        write_text_atomic(&path, &updated)?;
    }
    Ok(())
}

pub fn remove_local_ssh_config(host: &str) -> Result<bool> {
    let host = validate_ssh_host(host)?;
    let path = ssh_config_path()?;
    if !path.is_file() {
        return Ok(false);
    }
    let existing = read_text_or_empty(&path)?;
    let (updated, changed) = remove_ssh_config_content(&existing, &host);
    if changed {
        write_text_atomic(&path, &updated)?;
    }
    Ok(changed)
}

/// Refreshes all existing Cursor BYOK managed `RemoteForward` blocks when the
/// local proxy port or configured remote port changes.
pub fn sync_local_ssh_config_ports(
    extra_hosts: &[String],
    remote_port: u16,
    local_port: u16,
) -> Result<usize> {
    if remote_port < 1024 || local_port == 0 {
        return Ok(0);
    }
    let path = ssh_config_path()?;
    let existing = read_text_or_empty(&path)?;
    let mut hosts = list_managed_hosts_from_content(&existing);
    for host in extra_hosts {
        if let Ok(valid) = validate_ssh_host(host) {
            if !hosts.iter().any(|item| item.eq_ignore_ascii_case(&valid)) {
                hosts.push(valid);
            }
        }
    }
    if hosts.is_empty() {
        return Ok(0);
    }
    let mut updated = existing.clone();
    for host in &hosts {
        updated = upsert_ssh_config_content(&updated, host, remote_port, local_port);
    }
    if updated != existing {
        write_text_atomic(&path, &updated)?;
    }
    Ok(hosts.len())
}

/// Generates an idempotent POSIX shell script that installs the local BYOK CA
/// on the remote host, configures Molten's login shell (`~/.profile` and
/// `~/.bash_profile` if present) with a tunnel-guarded proxy export, and stops
/// stale remote Molten daemons so the next reconnect inherits the environment.
pub fn build_remote_install_script(ca_pem: &str, remote_port: u16) -> String {
    let encoded_ca = STANDARD.encode(ca_pem.as_bytes());
    format!(
        r#"set -eu
mkdir -p "$HOME/.cursor-byok"
chmod 700 "$HOME/.cursor-byok"
printf '%s' '{encoded_ca}' | (base64 -d 2>/dev/null || base64 -D) > "$HOME/.cursor-byok/ca.crt"
chmod 644 "$HOME/.cursor-byok/ca.crt"

update_profile() {{
  target="$1"
  tmp="$target.cursor-byok.tmp.$$"
  if [ -f "$target" ]; then
    awk '
      $0 == "{REMOTE_BLOCK_START}" {{ skip = 1; next }}
      $0 == "{REMOTE_BLOCK_END}" {{ skip = 0; next }}
      !skip {{ print }}
    ' "$target" > "$tmp"
  else
    : > "$tmp"
  fi
  cat >> "$tmp" <<'EOF'
{REMOTE_BLOCK_START}
__byok_port={remote_port}
__byok_ok=0
if [ -n "${{BASH_VERSION:-}}" ] && (exec 3<>"/dev/tcp/127.0.0.1/$__byok_port") 2>/dev/null; then
  __byok_ok=1
elif command -v nc >/dev/null 2>&1 && nc -z 127.0.0.1 "$__byok_port" >/dev/null 2>&1; then
  __byok_ok=1
fi
if [ "$__byok_ok" = "1" ]; then
  export HTTP_PROXY="http://127.0.0.1:$__byok_port"
  export HTTPS_PROXY="http://127.0.0.1:$__byok_port"
  export NO_PROXY="${{NO_PROXY:-localhost,127.0.0.1,::1}}"
  export NODE_EXTRA_CA_CERTS="$HOME/.cursor-byok/ca.crt"
fi
unset __byok_port __byok_ok
{REMOTE_BLOCK_END}
EOF
  mv -f "$tmp" "$target"
}}

update_profile "$HOME/.profile"
if [ -f "$HOME/.bash_profile" ]; then
  update_profile "$HOME/.bash_profile"
fi

for pid_file in \
  "$HOME/.cursor-agents/daemon.pid" \
  "$HOME/.grok/agent-host-daemon/daemon.pid" \
  "$HOME/.molten-glass/daemon.pid"; do
  if [ -f "$pid_file" ]; then
    pid="$(tr -dc '0-9' < "$pid_file" 2>/dev/null || true)"
    if [ -n "$pid" ]; then
      kill "$pid" 2>/dev/null || true
    fi
  fi
done
echo "cursor-byok-molten-ssh=ok"
"#
    )
}

pub fn build_remote_remove_script() -> String {
    format!(
        r#"set -eu
clean_profile() {{
  target="$1"
  [ -f "$target" ] || return 0
  tmp="$target.cursor-byok.tmp.$$"
  awk '
    $0 == "{REMOTE_BLOCK_START}" {{ skip = 1; next }}
    $0 == "{REMOTE_BLOCK_END}" {{ skip = 0; next }}
    !skip {{ print }}
  ' "$target" > "$tmp"
  mv -f "$tmp" "$target"
}}

clean_profile "$HOME/.profile"
clean_profile "$HOME/.bash_profile"
rm -f "$HOME/.cursor-byok/ca.crt"

for pid_file in \
  "$HOME/.cursor-agents/daemon.pid" \
  "$HOME/.grok/agent-host-daemon/daemon.pid" \
  "$HOME/.molten-glass/daemon.pid"; do
  if [ -f "$pid_file" ]; then
    pid="$(tr -dc '0-9' < "$pid_file" 2>/dev/null || true)"
    if [ -n "$pid" ]; then
      kill "$pid" 2>/dev/null || true
    fi
  fi
done
echo "cursor-byok-molten-ssh=removed"
"#
    )
}

/// Builds a manual copy-paste snippet for SSH hosts requiring interactive auth
/// (password / 2FA) where `ssh -o BatchMode=yes` cannot run automatically.
pub fn build_manual_setup_snippet(
    host: &str,
    ca_pem: &str,
    remote_port: u16,
    local_port: u16,
) -> String {
    let encoded_ca = STANDARD.encode(ca_pem.as_bytes());
    let host_display = if host.trim().is_empty() {
        "<your-ssh-host>"
    } else {
        host.trim()
    };
    format!(
        "# 1) Local ~/.ssh/config:\nHost {host_display}\n    RemoteForward 127.0.0.1:{remote_port} 127.0.0.1:{local_port}\n\n# 2) Run on remote SSH host ({host_display}):\nmkdir -p ~/.cursor-byok && printf '%s' '{encoded_ca}' | base64 -d > ~/.cursor-byok/ca.crt && cat >> ~/.profile <<'EOF'\n{REMOTE_BLOCK_START}\nif [ -n \"${{BASH_VERSION:-}}\" ] && (exec 3<>\"/dev/tcp/127.0.0.1/{remote_port}\") 2>/dev/null; then\n  export HTTP_PROXY=\"http://127.0.0.1:{remote_port}\"\n  export HTTPS_PROXY=\"http://127.0.0.1:{remote_port}\"\n  export NO_PROXY=\"${{NO_PROXY:-localhost,127.0.0.1,::1}}\"\n  export NODE_EXTRA_CA_CERTS=\"$HOME/.cursor-byok/ca.crt\"\nfi\n{REMOTE_BLOCK_END}\nEOF\n"
    )
}

/// Installs the remote CA + login profile over SSH and writes the local
/// `RemoteForward` entry in `~/.ssh/config`.
pub async fn setup_host(host: &str, ca_pem: &str, remote_port: u16, local_port: u16) -> Result<()> {
    let host = validate_ssh_host(host)?;
    if remote_port < 1024 || local_port == 0 {
        return Err(Error::Config(format!(
            "invalid Molten SSH tunnel ports: remote={remote_port}, local={local_port}"
        )));
    }
    let script = build_remote_install_script(ca_pem, remote_port);
    run_remote_script(&host, &script, SSH_SETUP_TIMEOUT).await?;
    upsert_local_ssh_config(&host, remote_port, local_port)?;
    Ok(())
}

/// Removes the local `~/.ssh/config` block and attempts best-effort remote cleanup.
pub async fn remove_host(host: &str) -> Result<bool> {
    let host = validate_ssh_host(host)?;
    remove_local_ssh_config(&host)?;
    let script = build_remote_remove_script();
    match run_remote_script(&host, &script, SSH_REMOVE_TIMEOUT).await {
        Ok(()) => Ok(true),
        Err(error) => {
            tracing::warn!(host = %host, %error, "removed local SSH RemoteForward; remote cleanup skipped");
            Ok(false)
        }
    }
}

async fn run_remote_script(host: &str, script: &str, timeout: Duration) -> Result<()> {
    let mut cmd = Command::new("ssh");
    cmd.arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg("--")
        .arg(host)
        .arg("sh -s")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let mut child = cmd.spawn().map_err(|error| {
        Error::Config(format!("failed to invoke ssh for host '{host}': {error}"))
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(script.as_bytes()).await.map_err(|error| {
            Error::Config(format!(
                "failed to stream setup script to SSH host '{host}': {error}"
            ))
        })?;
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            Error::Config(format!(
                "SSH setup for host '{host}' timed out after {}s (use manual setup if the host prompts for a password or 2FA)",
                timeout.as_secs()
            ))
        })?
        .map_err(|error| {
            Error::Config(format!("SSH setup for host '{host}' failed: {error}"))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(Error::Config(format!(
            "SSH setup for host '{host}' failed: {detail}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_host_validation_rejects_flag_injection_and_shell_metacharacters() {
        assert_eq!(
            validate_ssh_host("  prod-box.internal  ").unwrap(),
            "prod-box.internal"
        );
        assert!(validate_ssh_host("").is_err());
        assert!(validate_ssh_host("-oProxyCommand=id").is_err());
        assert!(validate_ssh_host("box;rm -rf /").is_err());
        assert!(validate_ssh_host("host with spaces").is_err());
    }

    #[test]
    fn ssh_config_upsert_update_and_remove_preserve_user_entries() {
        let initial = "Host prod-box\n    HostName 10.0.0.5\n    User ubuntu\n\nHost other\n    HostName 10.0.0.6\n";
        let added = upsert_ssh_config_content(initial, "prod-box", 18080, 60043);
        assert!(added.starts_with("# >>> cursor-byok molten-ssh: prod-box >>>\n"));
        assert!(added.contains("RemoteForward 127.0.0.1:18080 127.0.0.1:60043"));
        assert!(added.contains("HostName 10.0.0.5"));
        assert!(added.contains("Host other"));
        assert_eq!(list_managed_hosts_from_content(&added), vec!["prod-box"]);

        // Updating the local proxy port replaces the existing managed block without duplication.
        let updated = upsert_ssh_config_content(&added, "prod-box", 18080, 61111);
        assert_eq!(
            updated
                .matches("# >>> cursor-byok molten-ssh: prod-box >>>")
                .count(),
            1
        );
        assert!(updated.contains("RemoteForward 127.0.0.1:18080 127.0.0.1:61111"));
        assert!(!updated.contains("60043"));

        // Removing restores the user's untouched Host blocks.
        let (removed, changed) = remove_ssh_config_content(&updated, "prod-box");
        assert!(changed);
        assert!(!removed.contains("cursor-byok molten-ssh"));
        assert!(removed.contains("Host prod-box"));
        assert!(removed.contains("HostName 10.0.0.5"));
        assert!(removed.contains("Host other"));
        assert!(list_managed_hosts_from_content(&removed).is_empty());
    }

    #[test]
    fn remote_install_script_embeds_base64_ca_guarded_proxy_export_and_daemon_restart() {
        let ca = "-----BEGIN CERTIFICATE-----\nTESTCA\n-----END CERTIFICATE-----\n";
        let script = build_remote_install_script(ca, 18080);
        assert!(script.contains(&STANDARD.encode(ca.as_bytes())));
        assert!(script.contains("__byok_port=18080"));
        assert!(script.contains("NODE_EXTRA_CA_CERTS=\"$HOME/.cursor-byok/ca.crt\""));
        assert!(script.contains("update_profile \"$HOME/.profile\""));
        assert!(script.contains("update_profile \"$HOME/.bash_profile\""));
        assert!(script.contains(".cursor-agents/daemon.pid"));
    }
}
