use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(any(target_os = "windows", test))]
use std::io::{Cursor, Read};
#[cfg(any(target_os = "windows", target_os = "macos", test))]
use std::path::Path;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::{
    fs::{self, OpenOptions},
    io::Write,
    process::Command,
};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

#[cfg(target_os = "windows")]
mod replacement;

const PORTABLE_UPDATE_ENDPOINT: &str =
    "https://github.com/komeadanagito/cursor-byok/releases/latest/download/portable-latest.json";
const RELEASES_BASE_URL: &str = "https://github.com/komeadanagito/cursor-byok/releases/tag";
#[cfg(any(target_os = "windows", test))]
const WINDOWS_PAYLOAD_NAME: &str = "cursor-byok-desktop.exe";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PortableUpdateInfo {
    version: String,
    release_url: String,
    notes: Option<String>,
    can_install_in_app: bool,
}

pub fn run_replacement_if_requested() -> Option<ExitCode> {
    #[cfg(target_os = "windows")]
    {
        match replacement::request_from_args() {
            Ok(Some(request)) => return Some(replacement::run(request)),
            Ok(None) => {}
            Err(error) => {
                eprintln!("invalid portable update replacement request: {error}");
                return Some(ExitCode::FAILURE);
            }
        }
    }
    None
}

pub(crate) fn signal_ready_if_requested() -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    if let Some(path) = replacement::ready_marker_from_args() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, b"ready")?;
    }
    Ok(())
}

/// Checks the latest GitHub Release metadata without downloading any installer
/// or archive payload, so every desktop platform can notify users of updates.
#[tauri::command]
pub(crate) async fn check_portable_update(
    app: AppHandle,
) -> Result<Option<PortableUpdateInfo>, String> {
    let update = latest_update(&app).await?;
    Ok(update.map(|update| PortableUpdateInfo {
        can_install_in_app: can_install_update_in_app(&update),
        version: update.version,
        release_url: update.release_url,
        notes: update.notes,
    }))
}

fn can_install_update_in_app(update: &ResolvedPortableUpdate) -> bool {
    if cfg!(target_os = "windows") {
        update.windows_url.is_some()
    } else if cfg!(target_os = "macos") {
        update.macos_url.is_some() && current_macos_app_bundle().is_some()
    } else {
        false
    }
}

#[tauri::command]
pub(crate) async fn install_portable_update(
    app: AppHandle,
    expected_version: String,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let update = latest_update(&app)
            .await?
            .ok_or_else(|| "the selected update is no longer available".to_string())?;
        if update.version != expected_version {
            return Err(format!(
                "available update changed from {expected_version} to {}",
                update.version
            ));
        }
        let download_url = update
            .windows_url
            .ok_or_else(|| "update manifest does not include windows-x86_64".to_string())?;

        let target = std::env::current_exe()
            .map_err(|error| format!("failed to locate the running executable: {error}"))?;
        ensure_target_writable(&target)
            .map_err(|error| format!("the application directory is not writable: {error}"))?;

        let bytes = download_update_bytes(&download_url).await?;
        let payload = extract_windows_payload(&bytes)
            .map_err(|error| format!("invalid Windows update archive: {error}"))?;
        let staged = stage_payload(&target, &payload)
            .map_err(|error| format!("failed to stage the update: {error}"))?;

        let handshake = staged.with_extension("started");
        let _ = fs::remove_file(&handshake);
        let mut replacement = Command::new(&staged)
            .arg("--apply-portable-update")
            .arg("--update-target")
            .arg(&target)
            .arg("--update-wait-pid")
            .arg(std::process::id().to_string())
            .arg("--update-handshake")
            .arg(&handshake)
            .spawn()
            .map_err(|error| format!("failed to start the update replacement process: {error}"))?;
        wait_for_replacement_start(&mut replacement, &handshake).await?;

        app.exit(0);
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let update = latest_update(&app)
            .await?
            .ok_or_else(|| "the selected update is no longer available".to_string())?;
        if update.version != expected_version {
            return Err(format!(
                "available update changed from {expected_version} to {}",
                update.version
            ));
        }
        let download_url = update
            .macos_url
            .ok_or_else(|| format!("update manifest does not include {}", macos_platform_key()))?;
        let target_app = current_macos_app_bundle()
            .ok_or_else(|| "current executable is not running inside a .app bundle".to_string())?;
        ensure_target_writable(&target_app)
            .map_err(|error| format!("the application directory is not writable: {error}"))?;

        let bytes = download_update_bytes(&download_url).await?;
        let pid = std::process::id();
        let dmg_path =
            std::env::temp_dir().join(format!("queryone-byok-update-{expected_version}-{pid}.dmg"));
        let mount_dir =
            std::env::temp_dir().join(format!("queryone-byok-mount-{expected_version}-{pid}"));
        fs::write(&dmg_path, &bytes)
            .map_err(|error| format!("failed to write downloaded DMG: {error}"))?;

        spawn_macos_dmg_updater(&dmg_path, &mount_dir, &target_app, pid).map_err(|error| {
            let _ = fs::remove_file(&dmg_path);
            error
        })?;

        app.exit(0);
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (app, expected_version);
        Err("in-app updates are only supported on Windows and macOS".into())
    }
}

#[derive(Deserialize)]
struct PortableManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    platforms: HashMap<String, PortablePlatform>,
}

#[derive(Deserialize)]
struct PortablePlatform {
    url: String,
}

struct ResolvedPortableUpdate {
    version: String,
    release_url: String,
    notes: Option<String>,
    windows_url: Option<String>,
    macos_url: Option<String>,
}

fn update_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("cursor-byok-desktop/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|error| format!("failed to build update HTTP client: {error}"))
}

fn release_page_url(version: &str) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!("{RELEASES_BASE_URL}/v{clean}")
}

fn macos_platform_key() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "darwin-aarch64"
    } else {
        "darwin-x86_64"
    }
}

fn current_macos_app_bundle() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok()?;
        macos_app_bundle_from_exe(&exe)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_app_bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app.extension()?.to_str()? != "app" {
        return None;
    }
    Some(app.to_path_buf())
}

#[cfg(target_os = "macos")]
fn spawn_macos_dmg_updater(
    dmg_path: &Path,
    mount_dir: &Path,
    target_app: &Path,
    wait_pid: u32,
) -> Result<(), String> {
    let parent = target_app
        .parent()
        .ok_or_else(|| "target .app bundle has no parent directory".to_string())?;
    let app_name = target_app
        .file_name()
        .ok_or_else(|| "target .app bundle has no file name".to_string())?;
    let staged_app = parent.join(format!(".{}.update-{wait_pid}", app_name.to_string_lossy()));
    let backup_app = parent.join(format!(".{}.backup-{wait_pid}", app_name.to_string_lossy()));
    let script = r#"
set -eu
DMG="$1"
MOUNT_DIR="$2"
TARGET_APP="$3"
STAGED_APP="$4"
BACKUP_APP="$5"
WAIT_PID="$6"

cleanup() {
  hdiutil detach "$MOUNT_DIR" -quiet >/dev/null 2>&1 || hdiutil detach "$MOUNT_DIR" -force -quiet >/dev/null 2>&1 || true
  rm -rf "$MOUNT_DIR" "$DMG" "$STAGED_APP"
}
trap cleanup EXIT

while kill -0 "$WAIT_PID" >/dev/null 2>&1; do
  sleep 0.1
done

mkdir -p "$MOUNT_DIR"
hdiutil attach -nobrowse -readonly -mountpoint "$MOUNT_DIR" "$DMG" >/dev/null

SRC_APP=$(find "$MOUNT_DIR" -maxdepth 1 -name '*.app' -print -quit)
if [ -z "$SRC_APP" ]; then
  exit 1
fi

rm -rf "$STAGED_APP" "$BACKUP_APP"
ditto "$SRC_APP" "$STAGED_APP"
xattr -cr "$STAGED_APP" >/dev/null 2>&1 || true

mv "$TARGET_APP" "$BACKUP_APP"
if ! mv "$STAGED_APP" "$TARGET_APP"; then
  mv "$BACKUP_APP" "$TARGET_APP" || true
  exit 1
fi
rm -rf "$BACKUP_APP"
open "$TARGET_APP"
"#;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("queryone-byok-updater")
        .arg(dmg_path)
        .arg(mount_dir)
        .arg(target_app)
        .arg(staged_app)
        .arg(backup_app)
        .arg(wait_pid.to_string())
        .spawn()
        .map_err(|error| format!("failed to launch macOS update helper: {error}"))?;
    Ok(())
}

fn resolve_manifest_update(
    current: &str,
    manifest: PortableManifest,
) -> Option<ResolvedPortableUpdate> {
    if !is_newer_version(current, &manifest.version) {
        return None;
    }
    let clean_version = manifest.version.trim().trim_start_matches('v').to_string();
    let notes = manifest
        .notes
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let windows_url = manifest
        .platforms
        .get("windows-x86_64")
        .map(|platform| platform.url.clone())
        .filter(|url| !url.trim().is_empty());
    let macos_url = manifest
        .platforms
        .get(macos_platform_key())
        .map(|platform| platform.url.clone())
        .filter(|url| !url.trim().is_empty());

    Some(ResolvedPortableUpdate {
        release_url: release_page_url(&clean_version),
        version: clean_version,
        notes,
        windows_url,
        macos_url,
    })
}

async fn latest_update(app: &AppHandle) -> Result<Option<ResolvedPortableUpdate>, String> {
    let manifest: PortableManifest = update_http_client()?
        .get(PORTABLE_UPDATE_ENDPOINT)
        .send()
        .await
        .map_err(|error| format!("failed to check for updates: {error}"))?
        .error_for_status()
        .map_err(|error| format!("failed to fetch update manifest: {error}"))?
        .json()
        .await
        .map_err(|error| format!("failed to parse update manifest: {error}"))?;

    let current = app.package_info().version.to_string();
    Ok(resolve_manifest_update(&current, manifest))
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
async fn download_update_bytes(url: &str) -> Result<Vec<u8>, String> {
    let bytes = update_http_client()?
        .get(url)
        .send()
        .await
        .map_err(|error| format!("failed to download the update: {error}"))?
        .error_for_status()
        .map_err(|error| format!("failed to download the update: {error}"))?
        .bytes()
        .await
        .map_err(|error| format!("failed to read update payload: {error}"))?;
    Ok(bytes.to_vec())
}

fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Some(current) = parse_semver(current) else {
        return false;
    };
    let Some(candidate) = parse_semver(candidate) else {
        return false;
    };
    match candidate.0.cmp(&current.0) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        // A release without prerelease tags is newer than a prerelease of the same core version.
        std::cmp::Ordering::Equal => match (&current.1, &candidate.1) {
            (Some(cur_pre), None) => {
                let _ = cur_pre;
                true
            }
            (None, Some(_)) => false,
            (None, None) => false,
            (Some(cur_pre), Some(cand_pre)) => cand_pre > cur_pre,
        },
    }
}

fn parse_semver(raw: &str) -> Option<((u64, u64, u64), Option<String>)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let (core, pre) = match trimmed.split_once('-') {
        Some((core, pre)) => (core, Some(pre.to_string())),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(((major, minor, patch), pre))
}

#[cfg(target_os = "windows")]
async fn wait_for_replacement_start(
    child: &mut std::process::Child,
    handshake: &Path,
) -> Result<(), String> {
    let wait = async {
        loop {
            if handshake.is_file() {
                return Ok(());
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|error| format!("failed to inspect replacement process: {error}"))?
            {
                return Err(format!(
                    "update replacement process exited before it was ready: {status}"
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    let result = match tokio::time::timeout(std::time::Duration::from_secs(5), wait).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("update replacement process did not become ready".into());
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn ensure_target_writable(target: &Path) -> std::io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| std::io::Error::other("application executable has no parent directory"))?;
    let probe = parent.join(format!(
        ".cursor-byok-update-write-test-{}",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)?;
    file.write_all(b"test")?;
    drop(file);
    fs::remove_file(probe)
}

#[cfg(any(target_os = "windows", test))]
fn extract_windows_payload(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| format!("failed to open ZIP: {error}"))?;
    if archive.len() != 1 {
        return Err("archive must contain exactly one file".into());
    }
    let mut entry = archive
        .by_index(0)
        .map_err(|error| format!("failed to read ZIP entry: {error}"))?;
    let name = Path::new(entry.name())
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "archive entry has an invalid file name".to_string())?;
    if name != WINDOWS_PAYLOAD_NAME || entry.is_dir() {
        return Err(format!(
            "expected {WINDOWS_PAYLOAD_NAME}, found {}",
            entry.name()
        ));
    }
    let mut payload = Vec::with_capacity(entry.size() as usize);
    entry
        .read_to_end(&mut payload)
        .map_err(|error| format!("failed to extract executable: {error}"))?;
    if payload.len() < 2 || &payload[..2] != b"MZ" {
        return Err("payload is not a Windows executable".into());
    }
    Ok(payload)
}

#[cfg(target_os = "windows")]
fn stage_payload(target: &Path, payload: &[u8]) -> std::io::Result<PathBuf> {
    let directory = tempfile::Builder::new()
        .prefix("cursor-byok-portable-update-")
        .tempdir()?;
    let name = target
        .file_name()
        .ok_or_else(|| std::io::Error::other("application executable has no file name"))?;
    let path = directory.path().join(name);
    fs::write(&path, payload)?;
    let _ = directory.keep();
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn update_zip(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut archive = zip::ZipWriter::new(&mut bytes);
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(payload).unwrap();
            archive.finish().unwrap();
        }
        bytes.into_inner()
    }

    #[test]
    fn extracts_the_single_expected_windows_executable() {
        let bytes = update_zip(WINDOWS_PAYLOAD_NAME, b"MZpayload");
        assert_eq!(extract_windows_payload(&bytes).unwrap(), b"MZpayload");
    }

    #[test]
    fn rejects_unexpected_or_non_executable_payloads() {
        let wrong_name = update_zip("other.exe", b"MZpayload");
        assert!(extract_windows_payload(&wrong_name).is_err());
        let wrong_content = update_zip(WINDOWS_PAYLOAD_NAME, b"not an executable");
        assert!(extract_windows_payload(&wrong_content).is_err());
    }

    #[test]
    fn compares_semantic_versions_for_updates() {
        assert!(is_newer_version("1.1.8", "1.1.9"));
        assert!(is_newer_version("1.1.9", "1.1.10"));
        assert!(is_newer_version("1.2.0-beta.1", "1.2.0"));
        assert!(!is_newer_version("1.1.9", "1.1.9"));
        assert!(!is_newer_version("1.1.10", "1.1.9"));
        assert!(!is_newer_version("1.2.0", "1.2.0-beta.1"));
    }

    #[test]
    fn resolves_update_metadata_without_requiring_windows_payload_for_notification() {
        let manifest: PortableManifest = serde_json::from_str(
            r#"{
                "version": "v1.1.18",
                "notes": "Fix hidden models and WorkBuddy",
                "platforms": {}
            }"#,
        )
        .unwrap();
        let resolved = resolve_manifest_update("1.1.17", manifest).expect("newer update");
        assert_eq!(resolved.version, "1.1.18");
        assert_eq!(
            resolved.release_url,
            "https://github.com/komeadanagito/cursor-byok/releases/tag/v1.1.18"
        );
        assert_eq!(
            resolved.notes.as_deref(),
            Some("Fix hidden models and WorkBuddy")
        );
        assert_eq!(resolved.windows_url, None);

        let same_manifest: PortableManifest =
            serde_json::from_str(r#"{"version":"1.1.18","platforms":{}}"#).unwrap();
        assert!(resolve_manifest_update("1.1.18", same_manifest).is_none());
    }

    #[test]
    fn resolves_macos_dmg_url_and_app_bundle_path() {
        let key = macos_platform_key();
        let raw = format!(
            r#"{{
                "version": "1.1.20",
                "platforms": {{
                    "{key}": {{
                        "url": "https://github.com/komeadanagito/cursor-byok/releases/download/v1.1.20/QueryOne-Byok_1.1.20_aarch64.dmg"
                    }}
                }}
            }}"#
        );
        let manifest: PortableManifest = serde_json::from_str(&raw).unwrap();
        let resolved = resolve_manifest_update("1.1.19", manifest).expect("newer update");
        assert!(resolved.macos_url.as_deref().unwrap().ends_with(".dmg"));

        assert_eq!(
            macos_app_bundle_from_exe(Path::new(
                "/Applications/QueryOne-Byok.app/Contents/MacOS/cursor-byok-desktop"
            )),
            Some(PathBuf::from("/Applications/QueryOne-Byok.app"))
        );
        assert_eq!(
            macos_app_bundle_from_exe(Path::new("/usr/local/bin/cursor-byok-desktop")),
            None
        );
    }
}
