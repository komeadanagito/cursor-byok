//! Detects installed versions, checks latest releases, and runs upgrades for Grok Build, Zed, Delta, Claude Code, Codex, and Antigravity.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::{Error, Result};

const VERSION_CMD_TIMEOUT: Duration = Duration::from_secs(6);
const UPDATE_CMD_TIMEOUT: Duration = Duration::from_secs(180);
const HTTP_CHECK_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliToolId {
    Cursor,
    Zed,
    Delta,
    ClaudeCode,
    Codex,
    Antigravity,
}

impl CliToolId {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "cursor" | "grok_build" | "grok" => Ok(Self::Cursor),
            "zed" => Ok(Self::Zed),
            "delta" => Ok(Self::Delta),
            "claude" | "claude_code" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            other => Err(Error::Config(format!("unknown cli tool id: {other}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CliToolStatus {
    pub id: CliToolId,
    pub installed: bool,
    pub binary_path: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub can_update: bool,
    pub install_hint: Option<String>,
    pub download_url: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CliToolUpdateResult {
    pub status: CliToolStatus,
    pub output: String,
}

/// Isolated test harnesses set `CURSOR_CLI_PATH_ONLY=1` so developer-installed
/// Homebrew or system binaries never leak into a restricted PATH.
fn path_only() -> bool {
    std::env::var_os("CURSOR_CLI_PATH_ONLY").is_some_and(|value| !value.is_empty() && value != "0")
}

/// Resolves an executable on PATH, honoring Windows `.exe`/`.cmd`/`.bat`/`.ps1` shims.
pub fn resolve_executable(name_or_path: &str) -> Option<PathBuf> {
    resolve_executable_with(
        name_or_path,
        std::env::var_os("PATH").as_deref(),
        dirs::home_dir().as_deref(),
        path_only(),
    )
}

fn resolve_executable_with(
    name_or_path: &str,
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    path_only: bool,
) -> Option<PathBuf> {
    let candidate = Path::new(name_or_path);
    if candidate.components().count() > 1 || candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    let mut dirs = path_var
        .map(|value| std::env::split_paths(value).collect::<Vec<_>>())
        .unwrap_or_default();
    // Finder/Dock-launched macOS bundles inherit a minimal PATH without Homebrew or user bins.
    #[cfg(target_os = "macos")]
    if !path_only {
        for extra in ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"] {
            dirs.push(PathBuf::from(extra));
        }
        if let Some(home) = home {
            for rel in [
                ".local/bin",
                ".npm-global/bin",
                ".bun/bin",
                ".volta/bin",
                ".cargo/bin",
            ] {
                dirs.push(home.join(rel));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (home, path_only);
    resolve_executable_in_dirs(name_or_path, &dirs)
}

fn resolve_executable_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    #[cfg(windows)]
    let exts: &[&str] = &[".exe", ".cmd", ".bat", ".ps1", ""];
    #[cfg(not(windows))]
    let exts: &[&str] = &[""];

    for dir in dirs {
        // cmux wrappers delegate to a second PATH entry and also exist without the CLI.
        if dir
            .components()
            .any(|part| part.as_os_str() == "cmux-cli-shims")
        {
            continue;
        }
        for ext in exts {
            let file = if ext.is_empty() {
                dir.join(name)
            } else {
                dir.join(format!("{name}{ext}"))
            };
            if file.is_file() {
                return Some(file);
            }
        }
    }
    None
}

/// Locates the Antigravity CLI (`agy` / `antigravity`) binary on PATH or in standard install directories.
pub fn find_agy_executable() -> Option<PathBuf> {
    find_agy_executable_with(
        std::env::var_os("PATH").as_deref(),
        dirs::home_dir().as_deref(),
        path_only(),
    )
}

fn find_agy_executable_with(
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    path_only: bool,
) -> Option<PathBuf> {
    for name in ["agy", "antigravity"] {
        if let Some(path) = resolve_executable_with(name, path_var, home, path_only) {
            return Some(path);
        }
    }
    if let Some(home) = home {
        if let Some(path) = find_agy_executable_in(home) {
            return Some(path);
        }
    }
    if path_only {
        return None;
    }
    #[cfg(not(windows))]
    {
        for candidate in [
            "/opt/homebrew/bin/agy",
            "/usr/local/bin/agy",
            "/opt/homebrew/bin/antigravity",
            "/usr/local/bin/antigravity",
        ] {
            let path = PathBuf::from(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            for rel in [
                "Programs/antigravity/agy.exe",
                "Programs/antigravity/antigravity.exe",
                "antigravity/bin/agy.exe",
                "antigravity/bin/antigravity.exe",
            ] {
                let candidate = local.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_agy_executable_in(home: &Path) -> Option<PathBuf> {
    for rel in [
        ".gemini/bin/agy.exe",
        ".gemini/bin/agy",
        ".antigravity/bin/agy.exe",
        ".antigravity/bin/agy",
        ".gemini/antigravity/bin/agy.exe",
        ".gemini/antigravity/bin/agy",
        ".local/bin/agy.exe",
        ".local/bin/agy",
        ".local/bin/antigravity.exe",
        ".local/bin/antigravity",
    ] {
        let candidate = home.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(any(target_os = "macos", test))]
fn find_cursor_install_in_macos_dirs(app_dirs: &[PathBuf]) -> Option<(PathBuf, Option<PathBuf>)> {
    for dir in app_dirs {
        for name in ["Grok Build.app", "Cursor.app"] {
            let app = dir.join(name);
            let pkg = app.join("Contents/Resources/app/package.json");
            if app.is_dir() || pkg.is_file() {
                return Some((app, pkg.is_file().then_some(pkg)));
            }
        }
    }
    None
}

fn find_cursor_install() -> Option<(PathBuf, Option<PathBuf>)> {
    for name in ["grok-build", "cursor"] {
        if let Some(exe) = resolve_executable(name) {
            // e.g. D:\cursor\resources\app\bin\cursor.cmd -> D:\cursor\resources\app\package.json
            let pkg = exe
                .parent()
                .and_then(Path::parent)
                .map(|p| p.join("package.json"))
                .filter(|p| p.is_file());
            return Some((exe, pkg));
        }
    }
    if path_only() {
        return None;
    }
    #[cfg(windows)]
    {
        let mut bases = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local).join("Programs");
            bases.push(local.join("cursor"));
            bases.push(local.join("Cursor"));
            bases.push(local.join("Grok Build"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let pf = PathBuf::from(pf);
            bases.push(pf.join("cursor"));
            bases.push(pf.join("Cursor"));
        }
        for base in bases {
            let exe = base.join("Cursor.exe");
            let pkg = base.join("resources").join("app").join("package.json");
            if exe.is_file() || pkg.is_file() {
                return Some((
                    if exe.is_file() { exe } else { base },
                    pkg.is_file().then_some(pkg),
                ));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut app_dirs = vec![PathBuf::from("/Applications")];
        if let Some(home) = dirs::home_dir() {
            app_dirs.push(home.join("Applications"));
        }
        if let Some(found) = find_cursor_install_in_macos_dirs(&app_dirs) {
            return Some(found);
        }
    }
    #[cfg(target_os = "linux")]
    {
        for pkg_str in [
            "/usr/share/cursor/resources/app/package.json",
            "/opt/cursor/resources/app/package.json",
        ] {
            let pkg = PathBuf::from(pkg_str);
            if pkg.is_file() {
                return Some((pkg.clone(), Some(pkg)));
            }
        }
    }
    None
}

fn read_json_version(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    json.get("version")
        .and_then(Value::as_str)
        .and_then(extract_semver)
}

pub async fn check_tool_status(
    client: &reqwest::Client,
    id: CliToolId,
    check_latest: bool,
) -> CliToolStatus {
    match id {
        CliToolId::ClaudeCode => check_claude(client, check_latest).await,
        CliToolId::Codex => check_codex(client, check_latest).await,
        CliToolId::Antigravity => check_antigravity(client, check_latest).await,
        CliToolId::Cursor => check_cursor(client, check_latest).await,
        CliToolId::Zed => check_zed(client, check_latest).await,
        CliToolId::Delta => check_delta(client, check_latest).await,
    }
}

async fn check_claude(client: &reqwest::Client, check_latest: bool) -> CliToolStatus {
    let bin = resolve_executable("claude");
    let installed_version = match &bin {
        Some(exe) => run_version_cmd(exe, &["--version"]).await,
        None => None,
    };
    let (latest_version, error) = if check_latest {
        fetch_npm_latest(client, "@anthropic-ai/claude-code").await
    } else {
        (None, None)
    };
    let update_available = match (&installed_version, &latest_version) {
        (Some(cur), Some(lat)) => version_is_newer(cur, lat),
        _ => false,
    };
    let can_update = bin.is_some() || resolve_executable("npm").is_some();
    CliToolStatus {
        id: CliToolId::ClaudeCode,
        installed: bin.is_some(),
        binary_path: bin.map(|p| p.to_string_lossy().into_owned()),
        installed_version,
        latest_version,
        update_available,
        can_update,
        install_hint: Some("npm i -g @anthropic-ai/claude-code".into()),
        download_url: Some("https://docs.anthropic.com/en/docs/claude-code".into()),
        error,
    }
}

async fn check_codex(client: &reqwest::Client, check_latest: bool) -> CliToolStatus {
    let bin = resolve_executable("codex");
    let installed_version = match &bin {
        Some(exe) => run_version_cmd(exe, &["--version"]).await,
        None => None,
    };
    let (latest_version, error) = if check_latest {
        fetch_npm_latest(client, "@openai/codex").await
    } else {
        (None, None)
    };
    let update_available = match (&installed_version, &latest_version) {
        (Some(cur), Some(lat)) => version_is_newer(cur, lat),
        _ => false,
    };
    let can_update = resolve_executable("npm").is_some();
    CliToolStatus {
        id: CliToolId::Codex,
        installed: bin.is_some(),
        binary_path: bin.map(|p| p.to_string_lossy().into_owned()),
        installed_version,
        latest_version,
        update_available,
        can_update,
        install_hint: Some("npm i -g @openai/codex".into()),
        download_url: Some("https://github.com/openai/codex".into()),
        error,
    }
}

async fn check_antigravity(client: &reqwest::Client, check_latest: bool) -> CliToolStatus {
    let bin = find_agy_executable();
    let installed_version = match &bin {
        Some(exe) => {
            let sidecar_version = exe
                .parent()
                .map(|dir| dir.join("agy.version.json"))
                .and_then(|p| read_json_version(&p));
            match sidecar_version {
                Some(v) => Some(v),
                None => run_version_cmd(exe, &["--version"]).await,
            }
        }
        None => None,
    };
    let (latest_version, error) = if check_latest {
        fetch_agy_latest(client).await
    } else {
        (None, None)
    };
    let update_available = match (&installed_version, &latest_version) {
        (Some(cur), Some(lat)) => version_is_newer(cur, lat),
        _ => false,
    };
    CliToolStatus {
        id: CliToolId::Antigravity,
        installed: bin.is_some(),
        binary_path: bin.as_ref().map(|p| p.to_string_lossy().into_owned()),
        installed_version,
        latest_version,
        update_available,
        can_update: bin.is_some(),
        install_hint: Some("agy update".into()),
        download_url: Some("https://antigravity.google".into()),
        error,
    }
}

async fn check_cursor(client: &reqwest::Client, check_latest: bool) -> CliToolStatus {
    let found = find_cursor_install();
    let installed_version = match &found {
        Some((exe, Some(pkg))) => match read_json_version(pkg) {
            Some(v) => Some(v),
            None => run_version_cmd(exe, &["--version"]).await,
        },
        Some((exe, None)) => run_version_cmd(exe, &["--version"]).await,
        None => None,
    };
    let (latest_version, download_url, error) = if check_latest {
        fetch_cursor_latest(client).await
    } else {
        (None, Some("https://cursor.com/downloads".into()), None)
    };
    let update_available = match (&installed_version, &latest_version) {
        (Some(cur), Some(lat)) => version_is_newer(cur, lat),
        _ => false,
    };
    CliToolStatus {
        id: CliToolId::Cursor,
        installed: found.is_some(),
        binary_path: found.map(|(p, _)| p.to_string_lossy().into_owned()),
        installed_version,
        latest_version,
        update_available,
        can_update: false,
        install_hint: None,
        download_url,
        error,
    }
}

pub async fn update_tool(client: &reqwest::Client, id: CliToolId) -> Result<CliToolUpdateResult> {
    let output = match id {
        CliToolId::ClaudeCode => {
            if let Some(npm) = resolve_executable("npm") {
                run_update_cmd(&npm, &["install", "-g", "@anthropic-ai/claude-code@latest"]).await?
            } else if let Some(claude) = resolve_executable("claude") {
                run_update_cmd(&claude, &["update"]).await?
            } else {
                return Err(Error::Config(
                    "未检测到 npm 或 claude CLI，无法自动更新 Claude Code".into(),
                ));
            }
        }
        CliToolId::Codex => {
            let npm = resolve_executable("npm")
                .ok_or_else(|| Error::Config("未检测到 npm，无法自动更新 Codex".into()))?;
            run_update_cmd(&npm, &["install", "-g", "@openai/codex@latest"]).await?
        }
        CliToolId::Antigravity => {
            let agy = find_agy_executable()
                .ok_or_else(|| Error::Config("未检测到 agy CLI，请先安装 Antigravity".into()))?;
            run_update_cmd(&agy, &["update"]).await?
        }
        CliToolId::Cursor => {
            return Err(Error::Config(
                "Grok Build 为桌面应用，请通过官方安装包更新".into(),
            ));
        }
        CliToolId::Zed => {
            return Err(Error::Config("Zed 为桌面应用，请通过官方安装包更新".into()));
        }
        CliToolId::Delta => {
            return Err(Error::Config(
                "Delta 为桌面应用，请通过官方安装包更新".into(),
            ));
        }
    };

    let status = check_tool_status(client, id, true).await;
    Ok(CliToolUpdateResult { status, output })
}

async fn fetch_npm_latest(
    client: &reqwest::Client,
    package: &str,
) -> (Option<String>, Option<String>) {
    let url = format!("https://registry.npmjs.org/{package}/latest");
    let resp = match client
        .get(&url)
        .timeout(HTTP_CHECK_TIMEOUT)
        .header("accept", "application/json")
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => return (None, Some(format!("检查更新失败: {err}"))),
    };
    if !resp.status().is_success() {
        return (None, Some(format!("检查更新失败: HTTP {}", resp.status())));
    }
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(err) => return (None, Some(format!("解析版本信息失败: {err}"))),
    };
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .and_then(extract_semver);
    (version, None)
}

async fn fetch_cursor_latest(
    client: &reqwest::Client,
) -> (Option<String>, Option<String>, Option<String>) {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "aarch64") => "win32-arm64",
        ("windows", _) => "win32-x64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", _) => "darwin-x64",
        ("linux", "aarch64") => "linux-arm64",
        _ => "linux-x64",
    };
    let url = format!("https://cursor.com/api/download?platform={platform}&releaseTrack=stable");
    let fallback_url = Some("https://cursor.com/downloads".to_owned());
    let resp = match client
        .get(&url)
        .timeout(HTTP_CHECK_TIMEOUT)
        .header("accept", "application/json")
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => return (None, fallback_url, Some(format!("检查更新失败: {err}"))),
    };
    if !resp.status().is_success() {
        return (
            None,
            fallback_url,
            Some(format!("检查更新失败: HTTP {}", resp.status())),
        );
    }
    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(err) => return (None, fallback_url, Some(format!("解析版本信息失败: {err}"))),
    };
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .and_then(extract_semver);
    let download_url = body
        .get("downloadUrl")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or(fallback_url);
    (version, download_url, None)
}

async fn fetch_agy_latest(client: &reqwest::Client) -> (Option<String>, Option<String>) {
    let url = "https://antigravity.google/docs/changelog.md";
    let resp = match client.get(url).timeout(HTTP_CHECK_TIMEOUT).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => return (None, None),
    };
    let Ok(text) = resp.text().await else {
        return (None, None);
    };
    (parse_agy_cli_changelog_version(&text), None)
}

fn find_zed_install_in(base: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let app_candidates = ["Zed.exe", "zed.exe"];
    let cli_candidates = ["bin/zed.exe", "bin/zed", "Contents/MacOS/cli"];
    let app = app_candidates
        .iter()
        .map(|rel| base.join(rel))
        .find(|p| p.is_file());
    let cli = cli_candidates
        .iter()
        .map(|rel| base.join(rel))
        .find(|p| p.is_file());
    match (app, cli) {
        (Some(app_path), cli_path) => Some((app_path, cli_path)),
        (None, Some(cli_path)) => Some((cli_path.clone(), Some(cli_path))),
        (None, None) => None,
    }
}

#[cfg(any(target_os = "macos", test))]
fn find_zed_install_in_macos_dirs(app_dirs: &[PathBuf]) -> Option<(PathBuf, Option<PathBuf>)> {
    for dir in app_dirs {
        for name in ["Zed.app", "Zed Preview.app"] {
            let app = dir.join(name);
            if app.is_dir() {
                let cli = app.join("Contents/MacOS/cli");
                return Some((app, cli.is_file().then_some(cli)));
            }
        }
    }
    None
}

fn find_zed_install() -> Option<(PathBuf, Option<PathBuf>)> {
    if let Some(exe) = resolve_executable("zed") {
        return Some((exe.clone(), Some(exe)));
    }
    if path_only() {
        return None;
    }
    #[cfg(windows)]
    {
        let mut bases = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            bases.push(PathBuf::from(local).join("Programs").join("Zed"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            bases.push(PathBuf::from(pf).join("Zed"));
        }
        bases.push(PathBuf::from(r"D:\Zed"));
        bases.push(PathBuf::from(r"C:\Zed"));
        for base in bases {
            if let Some(found) = find_zed_install_in(&base) {
                return Some(found);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut app_dirs = vec![PathBuf::from("/Applications")];
        if let Some(home) = dirs::home_dir() {
            app_dirs.push(home.join("Applications"));
        }
        if let Some(found) = find_zed_install_in_macos_dirs(&app_dirs) {
            return Some(found);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            for rel in [".local/bin/zed", ".local/zed.app/bin/zed"] {
                let cli = home.join(rel);
                if cli.is_file() {
                    return Some((cli.clone(), Some(cli)));
                }
            }
        }
    }
    None
}

/// Requires an actual Delta desktop app bundle (`delta-app.exe` / `Delta.app`) so a standalone
/// `git-delta` syntax-highlighting binary on PATH is never misidentified as Zed Industries Delta.
fn find_delta_install_in(base: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let app = [
        "delta-app.exe",
        "Delta.exe",
        "Contents/MacOS/delta",
        "Contents/MacOS/Delta",
    ]
    .iter()
    .map(|rel| base.join(rel))
    .find(|p| p.is_file())?;
    let cli = ["bin/delta.exe", "bin/delta", "Contents/MacOS/cli"]
        .iter()
        .map(|rel| base.join(rel))
        .find(|p| p.is_file());
    Some((app, cli))
}

fn find_delta_install() -> Option<(PathBuf, Option<PathBuf>)> {
    if let Some(exe) = resolve_executable("delta") {
        if let Some(base) = exe.parent().and_then(Path::parent) {
            if let Some(found) = find_delta_install_in(base) {
                return Some(found);
            }
        }
    }
    if path_only() {
        return None;
    }
    #[cfg(windows)]
    {
        let mut bases = Vec::new();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            bases.push(PathBuf::from(local).join("Programs").join("Delta"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            bases.push(PathBuf::from(pf).join("Delta"));
        }
        bases.push(PathBuf::from(r"D:\Delta"));
        bases.push(PathBuf::from(r"C:\Delta"));
        for base in bases {
            if let Some(found) = find_delta_install_in(&base) {
                return Some(found);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut bases = vec![PathBuf::from("/Applications/Delta.app")];
        if let Some(home) = dirs::home_dir() {
            bases.push(home.join("Applications/Delta.app"));
        }
        for app in bases {
            if let Some(found) = find_delta_install_in(&app) {
                return Some(found);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            let base = home.join(".local/delta.app");
            if let Some(found) = find_delta_install_in(&base) {
                return Some(found);
            }
        }
    }
    None
}

async fn check_zed(client: &reqwest::Client, check_latest: bool) -> CliToolStatus {
    let found = find_zed_install();
    let installed_version = match &found {
        Some((_, Some(cli))) => run_version_cmd(cli, &["--version"]).await,
        Some((app, None)) => run_version_cmd(app, &["--version"]).await,
        None => None,
    };
    let (latest_version, error) = if check_latest {
        fetch_zed_latest(client).await
    } else {
        (None, None)
    };
    let update_available = match (&installed_version, &latest_version) {
        (Some(cur), Some(lat)) => version_is_newer(cur, lat),
        _ => false,
    };
    CliToolStatus {
        id: CliToolId::Zed,
        installed: found.is_some(),
        binary_path: found.map(|(p, _)| p.to_string_lossy().into_owned()),
        installed_version,
        latest_version,
        update_available,
        can_update: false,
        install_hint: None,
        download_url: Some("https://zed.dev/download".into()),
        error,
    }
}

async fn check_delta(client: &reqwest::Client, check_latest: bool) -> CliToolStatus {
    let found = find_delta_install();
    let installed_version = match &found {
        Some((_, Some(cli))) => run_version_cmd(cli, &["--version"]).await,
        Some((_, None)) => None,
        None => None,
    };
    let (latest_version, error) = if check_latest {
        fetch_delta_latest(client).await
    } else {
        (None, None)
    };
    let update_available = match (&installed_version, &latest_version) {
        (Some(cur), Some(lat)) => version_is_newer(cur, lat),
        _ => false,
    };
    CliToolStatus {
        id: CliToolId::Delta,
        installed: found.is_some(),
        binary_path: found.map(|(p, _)| p.to_string_lossy().into_owned()),
        installed_version,
        latest_version,
        update_available,
        can_update: false,
        install_hint: None,
        download_url: Some("https://delta.dev/download".into()),
        error,
    }
}

async fn fetch_zed_latest(client: &reqwest::Client) -> (Option<String>, Option<String>) {
    let gh_url = "https://api.github.com/repos/zed-industries/zed/releases/latest";
    if let Ok(resp) = client
        .get(gh_url)
        .timeout(HTTP_CHECK_TIMEOUT)
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "QueryOne-BYOK")
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(body) = resp.json::<Value>().await {
                if let Some(version) = body
                    .get("tag_name")
                    .and_then(Value::as_str)
                    .and_then(extract_semver)
                {
                    return (Some(version), None);
                }
            }
        }
    }
    let fallback_url = "https://zed.dev/releases/stable";
    let resp = match client
        .get(fallback_url)
        .timeout(HTTP_CHECK_TIMEOUT)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => return (None, Some(format!("检查更新失败: HTTP {}", r.status()))),
        Err(err) => return (None, Some(format!("检查更新失败: {err}"))),
    };
    let Ok(text) = resp.text().await else {
        return (None, None);
    };
    (extract_semver(&text), None)
}

async fn fetch_delta_latest(client: &reqwest::Client) -> (Option<String>, Option<String>) {
    let url = "https://delta.dev/docs/whats-in-the-latest.md";
    let resp = match client.get(url).timeout(HTTP_CHECK_TIMEOUT).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => return (None, Some(format!("检查更新失败: HTTP {}", r.status()))),
        Err(err) => return (None, Some(format!("检查更新失败: {err}"))),
    };
    let Ok(text) = resp.text().await else {
        return (None, None);
    };
    (parse_delta_changelog_version(&text), None)
}

fn parse_delta_changelog_version(markdown: &str) -> Option<String> {
    let mut in_frontmatter = false;
    let mut seen_frontmatter_open = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed == "---" {
            if !seen_frontmatter_open {
                seen_frontmatter_open = true;
                in_frontmatter = true;
                continue;
            } else if in_frontmatter {
                in_frontmatter = false;
                continue;
            }
        }
        if in_frontmatter {
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("## ") {
            if let Some(version) = extract_semver(heading) {
                return Some(version);
            }
        }
    }
    None
}

fn parse_agy_cli_changelog_version(markdown: &str) -> Option<String> {
    let mut in_cli_section = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            in_cli_section = heading.trim().eq_ignore_ascii_case("Antigravity CLI");
            continue;
        }
        if in_cli_section {
            if let Some(version) = extract_semver(trimmed) {
                return Some(version);
            }
        }
    }
    None
}

fn build_hidden_command(executable: &Path, args: &[&str]) -> Command {
    #[cfg(windows)]
    let mut cmd = {
        let ext = executable
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext == "cmd" || ext == "bat" {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(executable);
            c.args(args);
            c
        } else if ext == "ps1" {
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]);
            c.arg(executable);
            c.args(args);
            c
        } else {
            let mut c = Command::new(executable);
            c.args(args);
            c
        }
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new(executable);
        c.args(args);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

async fn run_version_cmd(executable: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = build_hidden_command(executable, args);
    let output = tokio::time::timeout(VERSION_CMD_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    extract_semver(&stdout).or_else(|| extract_semver(&stderr))
}

async fn run_update_cmd(executable: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = build_hidden_command(executable, args);
    let output = tokio::time::timeout(UPDATE_CMD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| Error::Provider("更新命令执行超时".into()))?
        .map_err(|err| Error::Provider(format!("启动更新命令失败: {err}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}").trim().to_owned();
    if !output.status.success() {
        let detail = if combined.is_empty() {
            format!("exit status {}", output.status)
        } else {
            combined.lines().last().unwrap_or(&combined).to_owned()
        };
        return Err(Error::Provider(format!("更新失败: {detail}")));
    }
    Ok(combined)
}

/// Extracts the first `major.minor.patch` semver token from arbitrary CLI output.
pub fn extract_semver(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'v')
        {
            let start = i;
            let mut parts = 0;
            let mut j = i;
            while j < bytes.len() {
                let num_start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j == num_start {
                    break;
                }
                parts += 1;
                if parts == 3 {
                    let end = j;
                    if end == bytes.len() || !bytes[end].is_ascii_digit() {
                        return Some(input[start..end].to_owned());
                    }
                    break;
                }
                if j < bytes.len() && bytes[j] == b'.' {
                    j += 1;
                } else {
                    break;
                }
            }
        }
        i += 1;
    }
    None
}

/// Returns `true` when `latest` is strictly greater than `installed`.
pub fn version_is_newer(installed: &str, latest: &str) -> bool {
    let Some(cur) = parse_semver_tuple(installed) else {
        return false;
    };
    let Some(lat) = parse_semver_tuple(latest) else {
        return false;
    };
    lat > cur
}

fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let semver = extract_semver(raw)?;
    let mut it = semver.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next()?.parse().ok()?;
    let patch = it.next()?.parse().ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_semver_parses_cli_version_outputs() {
        assert_eq!(
            extract_semver("2.1.337 (Claude Code)\n").as_deref(),
            Some("2.1.337")
        );
        assert_eq!(
            extract_semver("codex-cli 0.174.0").as_deref(),
            Some("0.174.0")
        );
        assert_eq!(extract_semver("v1.5.14").as_deref(), Some("1.5.14"));
        assert_eq!(extract_semver("no version here"), None);
    }

    #[test]
    fn version_comparison_detects_available_updates() {
        assert!(version_is_newer("1.5.14", "1.5.15"));
        assert!(version_is_newer("0.99.0", "0.174.0"));
        assert!(!version_is_newer("2.1.337", "2.1.337"));
        assert!(!version_is_newer("2.2.0", "2.1.337"));
    }

    #[test]
    fn find_agy_executable_discovers_gemini_bin_layout() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join(".gemini").join("bin").join("agy.exe");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(&bin, b"").unwrap();

        assert_eq!(find_agy_executable_in(dir.path()), Some(bin));
    }

    #[test]
    fn changelog_parser_extracts_antigravity_cli_version() {
        let md = "# Changelog\n\n## Antigravity App\n### 2.9.0\n\n## Antigravity CLI\n### 1.5.16 - 2026-12-01\n- fixes\n";
        assert_eq!(
            parse_agy_cli_changelog_version(md).as_deref(),
            Some("1.5.16")
        );
    }

    #[test]
    fn zed_and_delta_tool_ids_parse_cleanly() {
        assert_eq!(CliToolId::parse("zed").unwrap(), CliToolId::Zed);
        assert_eq!(CliToolId::parse("delta").unwrap(), CliToolId::Delta);
    }

    #[test]
    fn delta_changelog_parser_extracts_latest_release_version() {
        let md = "---\ntitle: \"Release notes\"\ndescription: \"1.0.0 ignored in frontmatter\"\n---\n\n# Release notes\n\n## [0.32.3 Dec 11, 2026](#0.32.3)\n\n* Fixed sandbox\n\n## [0.32.2 Dec 8, 2026](#0.32.2)\n";
        assert_eq!(parse_delta_changelog_version(md).as_deref(), Some("0.32.3"));
    }

    #[test]
    fn delta_install_locator_requires_delta_app_bundle_not_standalone_git_delta() {
        let fake_git_delta = tempfile::tempdir().unwrap();
        let git_delta_bin = fake_git_delta.path().join("bin").join("delta.exe");
        fs::create_dir_all(git_delta_bin.parent().unwrap()).unwrap();
        fs::write(&git_delta_bin, b"").unwrap();
        assert_eq!(find_delta_install_in(fake_git_delta.path()), None);

        let real_delta = tempfile::tempdir().unwrap();
        let app_exe = real_delta.path().join("delta-app.exe");
        let cli_exe = real_delta.path().join("bin").join("delta.exe");
        fs::create_dir_all(cli_exe.parent().unwrap()).unwrap();
        fs::write(&app_exe, b"").unwrap();
        fs::write(&cli_exe, b"").unwrap();
        assert_eq!(
            find_delta_install_in(real_delta.path()),
            Some((app_exe, Some(cli_exe)))
        );
    }

    #[test]
    fn delta_install_locator_accepts_lowercase_macos_binary() {
        let delta_app = tempfile::tempdir().unwrap();
        let bin = delta_app
            .path()
            .join("Contents")
            .join("MacOS")
            .join("delta");
        let cli = delta_app.path().join("Contents").join("MacOS").join("cli");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::write(&bin, b"").unwrap();
        fs::write(&cli, b"").unwrap();

        assert_eq!(
            find_delta_install_in(delta_app.path()),
            Some((bin, Some(cli)))
        );
    }

    #[test]
    fn macos_cursor_locator_detects_grok_build_app_bundle() {
        let apps = tempfile::tempdir().unwrap();
        let app = apps.path().join("Grok Build.app");
        let pkg = app
            .join("Contents")
            .join("Resources")
            .join("app")
            .join("package.json");
        fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        fs::write(&pkg, r#"{"version":"3.35.4"}"#).unwrap();

        assert_eq!(
            find_cursor_install_in_macos_dirs(&[apps.path().to_path_buf()]),
            Some((app, Some(pkg)))
        );
    }

    #[test]
    fn macos_zed_locator_detects_zed_preview_app_bundle() {
        let apps = tempfile::tempdir().unwrap();
        let app = apps.path().join("Zed Preview.app");
        let cli = app.join("Contents").join("MacOS").join("cli");
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::write(&cli, b"").unwrap();

        assert_eq!(
            find_zed_install_in_macos_dirs(&[apps.path().to_path_buf()]),
            Some((app, Some(cli)))
        );
    }

    #[test]
    fn cli_shim_without_a_backing_install_is_not_a_ready_agent() {
        let root = tempfile::tempdir().unwrap();
        let shim = root.path().join("cmux-cli-shims").join("session");
        fs::create_dir_all(&shim).unwrap();
        fs::write(shim.join("claude"), b"").unwrap();
        assert_eq!(resolve_executable_in_dirs("claude", &[shim]), None);
    }

    #[test]
    fn executable_resolver_searches_fallback_dirs_when_primary_path_misses() {
        let primary = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        let bin = fallback.path().join("claude");
        fs::write(&bin, b"").unwrap();

        assert_eq!(
            resolve_executable_in_dirs(
                "claude",
                &[primary.path().to_path_buf(), fallback.path().to_path_buf()]
            ),
            Some(bin)
        );
    }

    #[test]
    fn path_only_mode_excludes_host_fallbacks_and_keeps_explicit_paths() {
        let empty = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let hidden_in_home = home.path().join(".local").join("bin").join("codex");
        fs::create_dir_all(hidden_in_home.parent().unwrap()).unwrap();
        fs::write(&hidden_in_home, b"").unwrap();
        let path_var = empty.path().as_os_str();

        assert_eq!(
            resolve_executable_with("codex", Some(path_var), Some(home.path()), true),
            None
        );
        assert_eq!(
            resolve_executable_with(
                hidden_in_home.to_str().unwrap(),
                Some(path_var),
                Some(home.path()),
                true
            ),
            Some(hidden_in_home.clone())
        );
        assert_eq!(
            find_agy_executable_with(Some(path_var), Some(home.path()), true),
            None
        );

        let home_agy = home.path().join(".gemini").join("bin").join("agy");
        fs::create_dir_all(home_agy.parent().unwrap()).unwrap();
        fs::write(&home_agy, b"").unwrap();
        assert_eq!(
            find_agy_executable_with(Some(path_var), Some(home.path()), true),
            Some(home_agy)
        );
    }
}
