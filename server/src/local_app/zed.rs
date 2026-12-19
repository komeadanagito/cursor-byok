//! Projects local gateway models and credentials into Zed and detects Zed and Delta installations.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::{api::byok::PublicGatewayModel, Error, Result};

pub const ZED_PROVIDER_KEY: &str = "QueryOne";
pub const ZED_API_KEY_ENV: &str = "QUERYONE_API_KEY";
const DEFAULT_CONTEXT_WINDOW_TOKENS: u64 = 200_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LocalEditorDetection {
    pub zed_installed: bool,
    pub zed_binary_path: Option<String>,
    pub zed_settings_path: String,
    pub delta_installed: bool,
    pub delta_binary_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZedProjectionOutcome {
    pub effective_default_model: String,
    pub saved_previous_default_model: Option<Value>,
}

pub fn detect_editors() -> Result<LocalEditorDetection> {
    let settings_path = zed_settings_path()?;
    let zed_binary = find_zed_binary();
    let delta_binary = find_delta_binary();
    Ok(LocalEditorDetection {
        zed_installed: zed_binary.is_some() || settings_path.exists(),
        zed_binary_path: zed_binary.map(|p| p.to_string_lossy().into_owned()),
        zed_settings_path: settings_path.to_string_lossy().into_owned(),
        delta_installed: delta_binary.is_some() || delta_data_exists(),
        delta_binary_path: delta_binary.map(|p| p.to_string_lossy().into_owned()),
    })
}

pub fn zed_settings_path() -> Result<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| Error::Config("cannot resolve user home directory".into()))?;
    match std::env::consts::OS {
        "windows" => Ok(std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"))
            .join("Zed")
            .join("settings.json")),
        "macos" => Ok(home.join(".config").join("zed").join("settings.json")),
        _ => Ok(std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("zed")
            .join("settings.json")),
    }
}

pub fn settings_applied_at(settings_path: &Path, gateway_url: &str) -> bool {
    let Ok(root) = read_jsonc_object(settings_path) else {
        return false;
    };
    root.get("language_models")
        .and_then(Value::as_object)
        .and_then(|lm| lm.get("openai_compatible"))
        .and_then(Value::as_object)
        .and_then(|compat| compat.get(ZED_PROVIDER_KEY))
        .and_then(Value::as_object)
        .and_then(|provider| provider.get("api_url"))
        .and_then(Value::as_str)
        == Some(gateway_url)
}

pub fn apply_zed_settings_at(
    settings_path: &Path,
    gateway_url: &str,
    models: &[PublicGatewayModel],
    preferred_default_model: &str,
    effort: &str,
    existing_saved_default: Option<Value>,
) -> Result<ZedProjectionOutcome> {
    let mut root = read_jsonc_object(settings_path)?;

    let saved_previous_default_model = if existing_saved_default.is_some() {
        existing_saved_default
    } else {
        root.get("agent")
            .and_then(Value::as_object)
            .and_then(|agent| agent.get("default_model"))
            .filter(|current| {
                current
                    .get("provider")
                    .and_then(Value::as_str)
                    .is_none_or(|provider| provider != ZED_PROVIDER_KEY)
            })
            .cloned()
    };

    let existing_queryone_default = root
        .get("agent")
        .and_then(Value::as_object)
        .and_then(|agent| agent.get("default_model"))
        .and_then(Value::as_object)
        .filter(|current| current.get("provider").and_then(Value::as_str) == Some(ZED_PROVIDER_KEY))
        .cloned();

    let preferred = preferred_default_model.trim();
    let in_zed_model = existing_queryone_default
        .as_ref()
        .and_then(|current| current.get("model"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let chosen = models
        .iter()
        .find(|m| !preferred.is_empty() && (m.internal_id == preferred || m.public_id == preferred))
        .or_else(|| {
            models.iter().find(|m| {
                !in_zed_model.is_empty()
                    && (m.public_id == in_zed_model || m.internal_id == in_zed_model)
            })
        })
        .or_else(|| models.first());
    let effective_default_model = chosen.map(|m| m.internal_id.clone()).unwrap_or_default();

    let available_models: Vec<Value> = models
        .iter()
        .map(|model| {
            let display_name = if model.display_name.contains(&model.group_name) {
                model.display_name.clone()
            } else {
                format!("{} · {}", model.display_name, model.group_name)
            };
            let mut entry = Map::new();
            entry.insert("name".into(), Value::String(model.public_id.clone()));
            entry.insert("display_name".into(), Value::String(display_name));
            entry.insert(
                "max_tokens".into(),
                Value::Number(
                    model
                        .context_window_tokens
                        .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS)
                        .into(),
                ),
            );
            if let Some(max_output) = model.max_output_tokens {
                entry.insert("max_output_tokens".into(), Value::Number(max_output.into()));
            }
            entry.insert(
                "capabilities".into(),
                json!({
                    "tools": true,
                    "images": model.supports_images,
                    "parallel_tool_calls": true,
                    "prompt_cache_key": true,
                    "chat_completions": false,
                }),
            );
            Value::Object(entry)
        })
        .collect();

    let lm = ensure_object(&mut root, "language_models");
    let compat = ensure_object(lm, "openai_compatible");
    compat.insert(
        ZED_PROVIDER_KEY.into(),
        json!({
            "api_url": gateway_url,
            "available_models": available_models,
        }),
    );

    if let Some(selected) = chosen {
        let agent = ensure_object(&mut root, "agent");
        let mut default_model = Map::new();
        default_model.insert("provider".into(), Value::String(ZED_PROVIDER_KEY.into()));
        default_model.insert("model".into(), Value::String(selected.public_id.clone()));
        let trimmed_effort = effort.trim();
        if !trimmed_effort.is_empty() {
            default_model.insert("enable_thinking".into(), Value::Bool(true));
            default_model.insert("effort".into(), Value::String(trimmed_effort.into()));
        } else if let Some(prev_q) = &existing_queryone_default {
            if let Some(thinking) = prev_q.get("enable_thinking") {
                default_model.insert("enable_thinking".into(), thinking.clone());
            }
            if let Some(prev_effort) = prev_q.get("effort") {
                default_model.insert("effort".into(), prev_effort.clone());
            }
        }
        agent.insert("default_model".into(), Value::Object(default_model));
    }

    write_json_atomic(settings_path, &root)?;

    Ok(ZedProjectionOutcome {
        effective_default_model,
        saved_previous_default_model,
    })
}

pub fn remove_zed_settings_at(
    settings_path: &Path,
    restore_default_model: Option<&Value>,
) -> Result<()> {
    if !settings_path.exists() {
        return Ok(());
    }
    let mut root = read_jsonc_object(settings_path)?;

    let mut clear_lm = false;
    if let Some(lm) = root
        .get_mut("language_models")
        .and_then(Value::as_object_mut)
    {
        let mut clear_compat = false;
        if let Some(compat) = lm
            .get_mut("openai_compatible")
            .and_then(Value::as_object_mut)
        {
            compat.remove(ZED_PROVIDER_KEY);
            clear_compat = compat.is_empty();
        }
        if clear_compat {
            lm.remove("openai_compatible");
        }
        clear_lm = lm.is_empty();
    }
    if clear_lm {
        root.remove("language_models");
    }

    let mut clear_agent = false;
    if let Some(agent) = root.get_mut("agent").and_then(Value::as_object_mut) {
        if let Some(favorites) = agent
            .get_mut("favorite_models")
            .and_then(Value::as_array_mut)
        {
            favorites.retain(|item| {
                item.get("provider").and_then(Value::as_str) != Some(ZED_PROVIDER_KEY)
            });
        }
        let is_ours = agent
            .get("default_model")
            .and_then(|m| m.get("provider"))
            .and_then(Value::as_str)
            == Some(ZED_PROVIDER_KEY);
        if is_ours {
            match restore_default_model
                .filter(|v| v.get("provider").and_then(Value::as_str) != Some(ZED_PROVIDER_KEY))
            {
                Some(previous) => {
                    agent.insert("default_model".into(), previous.clone());
                }
                None => {
                    agent.remove("default_model");
                }
            }
        }
        clear_agent = agent.is_empty();
    }
    if clear_agent {
        root.remove("agent");
    }

    write_json_atomic(settings_path, &root)
}

fn read_jsonc_object(path: &Path) -> Result<Map<String, Value>> {
    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(error.into()),
    };
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = json5::from_str(&raw)
        .map_err(|error| Error::Config(format!("parse Zed settings.json failed: {error}")))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(Error::Config(
            "Zed settings.json root must be a JSON object".into(),
        )),
    }
}

fn ensure_object<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    if !parent.get(key).is_some_and(Value::is_object) {
        parent.insert(key.into(), Value::Object(Map::new()));
    }
    parent
        .get_mut(key)
        .and_then(Value::as_object_mut)
        .expect("object inserted above")
}

fn write_json_atomic(path: &Path, map: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(map.clone()))?;
    bytes.push(b'\n');
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, bytes)?;
    fs::rename(temp, path)?;
    Ok(())
}

pub fn sync_os_credentials(gateway_url: &str, api_key: &str) {
    if api_key.trim().is_empty() {
        return;
    }
    #[cfg(windows)]
    windows_credentials::write(gateway_url, api_key);
    #[cfg(target_os = "macos")]
    macos_credentials::write(gateway_url, api_key);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = gateway_url;
}

pub fn clear_os_credentials(gateway_url: Option<&str>) {
    #[cfg(windows)]
    windows_credentials::clear(gateway_url);
    #[cfg(target_os = "macos")]
    macos_credentials::clear(gateway_url);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = gateway_url;
}

/// Formats the Windows Credential Manager `TargetName` expected by `gpui_windows::WindowsPlatform`.
fn zed_keychain_target(gateway_url: &str) -> String {
    format!("zed:url={gateway_url}")
}

#[cfg(windows)]
mod windows_credentials {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};

    use super::{zed_keychain_target, ZED_API_KEY_ENV};

    const CRED_TYPE_GENERIC: u32 = 1;
    const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
    const HWND_BROADCAST: isize = 0xffff;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    #[repr(C)]
    struct CredentialW {
        flags: u32,
        cred_type: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written_low: u32,
        last_written_high: u32,
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut u8,
        target_alias: *mut u16,
        user_name: *mut u16,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredWriteW(credential: *const CredentialW, flags: u32) -> i32;
        fn CredDeleteW(target_name: *const u16, cred_type: u32, flags: u32) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: *const u16,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }

    fn wide_nul(value: &str) -> Vec<u16> {
        OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn broadcast_env_change() {
        let param = wide_nul("Environment");
        let mut result = 0usize;
        // SAFETY: `param` is NUL-terminated UTF-16 and `result` points to stack storage.
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                param.as_ptr(),
                SMTO_ABORTIFHUNG,
                1_000,
                &mut result,
            );
        }
    }

    pub(super) fn write(gateway_url: &str, api_key: &str) {
        if let Ok(env_key) = windows_registry::CURRENT_USER.create("Environment") {
            if env_key.set_string(ZED_API_KEY_ENV, api_key).is_ok() {
                broadcast_env_change();
            }
        }
        let zed_target = zed_keychain_target(gateway_url);
        let mut target = wide_nul(&zed_target);
        let mut user = wide_nul("bearer");
        let mut blob = api_key.as_bytes().to_vec();
        let cred = CredentialW {
            flags: 0,
            cred_type: CRED_TYPE_GENERIC,
            target_name: target.as_mut_ptr(),
            comment: ptr::null_mut(),
            last_written_low: 0,
            last_written_high: 0,
            credential_blob_size: blob.len() as u32,
            credential_blob: blob.as_mut_ptr(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null_mut(),
            user_name: user.as_mut_ptr(),
        };
        // SAFETY: All pointers in `cred` remain valid for the duration of `CredWriteW`.
        unsafe {
            let _ = CredWriteW(&cred, 0);
        }
    }

    pub(super) fn clear(gateway_url: Option<&str>) {
        if let Ok(env_key) = windows_registry::CURRENT_USER.create("Environment") {
            if env_key.remove_value(ZED_API_KEY_ENV).is_ok() {
                broadcast_env_change();
            }
        }
        if let Some(url) = gateway_url.filter(|u| !u.is_empty()) {
            for candidate in [zed_keychain_target(url), url.to_owned()] {
                let target = wide_nul(&candidate);
                // SAFETY: `target` is NUL-terminated UTF-16.
                unsafe {
                    let _ = CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_credentials {
    use std::process::Command;

    use super::ZED_API_KEY_ENV;

    pub(super) fn write(gateway_url: &str, api_key: &str) {
        let _ = Command::new("launchctl")
            .args(["setenv", ZED_API_KEY_ENV, api_key])
            .status();
        let _ = Command::new("security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                gateway_url,
                "-a",
                "bearer",
                "-w",
                api_key,
            ])
            .status();
    }

    pub(super) fn clear(gateway_url: Option<&str>) {
        let _ = Command::new("launchctl")
            .args(["unsetenv", ZED_API_KEY_ENV])
            .status();
        if let Some(url) = gateway_url.filter(|u| !u.is_empty()) {
            let _ = Command::new("security")
                .args(["delete-generic-password", "-s", url, "-a", "bearer"])
                .status();
        }
    }
}

fn find_zed_binary() -> Option<PathBuf> {
    if let Some(found) = super::cli_tools::resolve_executable("zed") {
        return Some(found);
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            for rel in ["Programs/Zed/Zed.exe", "Zed/Zed.exe"] {
                let candidate = local.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for abs in [r"D:\Zed\Zed.exe", r"C:\Program Files\Zed\Zed.exe"] {
            let candidate = PathBuf::from(abs);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut app_dirs = vec![PathBuf::from("/Applications")];
        if let Some(home) = dirs::home_dir() {
            app_dirs.push(home.join("Applications"));
        }
        for dir in app_dirs {
            for rel in [
                "Zed.app/Contents/MacOS/zed",
                "Zed Preview.app/Contents/MacOS/zed",
            ] {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_delta_binary() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            for rel in [
                "Programs/Delta/delta-app.exe",
                "Programs/Delta/bin/delta.exe",
            ] {
                let candidate = local.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        let d_drive = PathBuf::from(r"D:\Delta\delta-app.exe");
        if d_drive.is_file() {
            return Some(d_drive);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut app_dirs = vec![PathBuf::from("/Applications")];
        if let Some(home) = dirs::home_dir() {
            app_dirs.push(home.join("Applications"));
        }
        for dir in app_dirs {
            for rel in [
                "Delta.app/Contents/MacOS/delta",
                "Delta.app/Contents/MacOS/Delta",
            ] {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn delta_data_exists() -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    #[cfg(windows)]
    {
        let roaming = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"))
            .join("delta");
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local"))
            .join("delta");
        roaming.is_dir() || local.is_dir()
    }
    #[cfg(not(windows))]
    {
        home.join(".config").join("delta").is_dir()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    fn sample_models() -> Vec<PublicGatewayModel> {
        vec![
            PublicGatewayModel {
                public_id: "QueryOne/gpt-5.4".into(),
                internal_id: "aaaa1111".into(),
                display_name: "GPT-5.4".into(),
                group_name: "QueryOne".into(),
                is_plugin: false,
                plugin_id: None,
                supports_images: true,
                context_window_tokens: Some(272_000),
                max_output_tokens: Some(32_768),
            },
            PublicGatewayModel {
                public_id: "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex".into(),
                internal_id: "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex".into(),
                display_name: "GPT-5.3 Codex".into(),
                group_name: "Codex".into(),
                is_plugin: true,
                plugin_id: Some("dev.cursorbyok.examples.codex-auth".into()),
                supports_images: false,
                context_window_tokens: None,
                max_output_tokens: Some(16_384),
            },
        ]
    }

    #[test]
    fn enabling_zed_projects_queryone_provider_and_saves_previous_default_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Zed").join("settings.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"// Zed settings
{
  "agent": {
    "default_model": {
      "provider": "zed.dev",
      "model": "gpt-6-luna",
      "enable_thinking": true,
      "effort": "medium"
    },
    "favorite_models": [
      { "provider": "zed.dev", "model": "claude-sonnet-4-5" }
    ],
  },
  "ui_font_size": 16,
}
"#,
        )
        .unwrap();

        let outcome = apply_zed_settings_at(
            &path,
            "http://127.0.0.1:60042/byok/v1",
            &sample_models(),
            "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex",
            "high",
            None,
        )
        .unwrap();

        assert_eq!(
            outcome.effective_default_model,
            "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex"
        );
        assert_eq!(
            outcome.saved_previous_default_model,
            Some(json!({
                "provider": "zed.dev",
                "model": "gpt-6-luna",
                "enable_thinking": true,
                "effort": "medium"
            }))
        );
        assert!(settings_applied_at(&path, "http://127.0.0.1:60042/byok/v1"));

        let parsed: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed["ui_font_size"], json!(16));
        let provider = &parsed["language_models"]["openai_compatible"][ZED_PROVIDER_KEY];
        assert_eq!(provider["api_url"], json!("http://127.0.0.1:60042/byok/v1"));
        let available = provider["available_models"].as_array().unwrap();
        assert_eq!(available.len(), 2);
        assert_eq!(available[0]["name"], json!("QueryOne/gpt-5.4"));
        assert_eq!(available[0]["max_tokens"], json!(272_000));
        assert_eq!(available[0]["max_output_tokens"], json!(32_768));
        assert_eq!(available[0]["capabilities"]["tools"], json!(true));
        assert_eq!(available[0]["capabilities"]["images"], json!(true));
        assert_eq!(
            available[0]["capabilities"]["parallel_tool_calls"],
            json!(true)
        );
        assert_eq!(
            available[0]["capabilities"]["prompt_cache_key"],
            json!(true)
        );
        assert_eq!(
            available[0]["capabilities"]["chat_completions"],
            json!(false)
        );
        assert_eq!(available[1]["capabilities"]["images"], json!(false));
        assert_eq!(
            available[1]["capabilities"]["prompt_cache_key"],
            json!(true)
        );
        assert_eq!(available[1]["max_tokens"], json!(200_000));
        assert_eq!(
            zed_keychain_target("http://127.0.0.1:60042/byok/v1"),
            "zed:url=http://127.0.0.1:60042/byok/v1"
        );

        assert_eq!(
            parsed["agent"]["default_model"],
            json!({
                "provider": ZED_PROVIDER_KEY,
                "model": "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex",
                "enable_thinking": true,
                "effort": "high"
            })
        );
    }

    #[test]
    fn disabling_zed_removes_queryone_provider_and_restores_original_default_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original_default = json!({
            "provider": "zed.dev",
            "model": "gpt-6-luna",
            "enable_thinking": true,
            "effort": "medium"
        });
        fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "agent": {
                    "default_model": original_default,
                    "favorite_models": [
                        { "provider": "zed.dev", "model": "claude-sonnet-4-5" },
                        { "provider": "QueryOne", "model": "QueryOne/gpt-5.4" }
                    ]
                },
                "theme": "One Dark"
            }))
            .unwrap(),
        )
        .unwrap();

        let outcome = apply_zed_settings_at(
            &path,
            "http://127.0.0.1:60042/byok/v1",
            &sample_models(),
            "",
            "",
            None,
        )
        .unwrap();
        assert_eq!(outcome.effective_default_model, "aaaa1111");
        let active_doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            active_doc["agent"]["default_model"]["model"],
            json!("QueryOne/gpt-5.4")
        );

        remove_zed_settings_at(&path, outcome.saved_previous_default_model.as_ref()).unwrap();
        assert!(!settings_applied_at(
            &path,
            "http://127.0.0.1:60042/byok/v1"
        ));

        let restored: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(restored["theme"], json!("One Dark"));
        assert!(restored.get("language_models").is_none());
        assert_eq!(restored["agent"]["default_model"], original_default);
        assert_eq!(
            restored["agent"]["favorite_models"],
            json!([{ "provider": "zed.dev", "model": "claude-sonnet-4-5" }])
        );
    }

    #[test]
    fn resyncing_zed_heals_default_model_when_previous_selection_was_removed_and_keeps_original_backup(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original_backup = json!({ "provider": "zed.dev", "model": "gpt-6-luna" });
        let models = sample_models();

        let first = apply_zed_settings_at(
            &path,
            "http://127.0.0.1:60042/byok/v1",
            &models,
            "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex",
            "",
            Some(original_backup.clone()),
        )
        .unwrap();
        assert_eq!(
            first.saved_previous_default_model,
            Some(original_backup.clone())
        );

        let second = apply_zed_settings_at(
            &path,
            "http://127.0.0.1:60042/byok/v1",
            &models[..1],
            "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex",
            "",
            first.saved_previous_default_model,
        )
        .unwrap();
        assert_eq!(second.effective_default_model, "aaaa1111");
        assert_eq!(second.saved_previous_default_model, Some(original_backup));
    }

    #[test]
    fn resyncing_zed_preserves_user_selected_queryone_model_and_effort_changed_inside_zed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let models = sample_models();

        // Initial projection picks the first model when no override is configured.
        apply_zed_settings_at(
            &path,
            "http://127.0.0.1:60042/byok/v1",
            &models,
            "",
            "",
            None,
        )
        .unwrap();

        // Simulate the user switching to the second QueryOne model and setting low effort inside Zed UI.
        let mut edited: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        edited["agent"]["default_model"] = json!({
            "provider": "QueryOne",
            "model": "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex",
            "enable_thinking": true,
            "effort": "low"
        });
        fs::write(&path, serde_json::to_vec_pretty(&edited).unwrap()).unwrap();

        // Resyncing after model pool changes (with empty override) must keep the user's in-Zed choice.
        let resynced = apply_zed_settings_at(
            &path,
            "http://127.0.0.1:60042/byok/v1",
            &models,
            "",
            "",
            None,
        )
        .unwrap();
        assert_eq!(
            resynced.effective_default_model,
            "plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex"
        );
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            after["agent"]["default_model"]["model"],
            json!("plugin:dev.cursorbyok.examples.codex-auth/codex/gpt-5.3-codex")
        );
        assert_eq!(after["agent"]["default_model"]["effort"], json!("low"));
    }
}
