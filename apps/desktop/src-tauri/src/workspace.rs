//! Opens native workspace tools from the desktop Agent window.
use std::path::Path;
pub mod terminal;
use tauri::{
    webview::{NewWindowResponse, WebviewBuilder},
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Rect, WebviewUrl,
};
use url::Url;

fn web_url(value: &str) -> Result<Url, String> {
    Url::parse(value)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or_else(|| "Browser requires an HTTP or HTTPS address without credentials".into())
}

fn directory(value: &str) -> Result<&Path, String> {
    let path = Path::new(value);
    if path.is_absolute() && path.is_dir() {
        Ok(path)
    } else {
        Err("Terminal requires an existing local project folder".into())
    }
}

#[derive(serde::Deserialize)]
pub struct BrowserBounds {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    selector: Option<String>,
}

impl BrowserBounds {
    fn rect(&self) -> Result<Rect, String> {
        if self.width == 0 || self.height == 0 {
            return Err("Browser panel has no visible area".into());
        }
        Ok(Rect {
            position: LogicalPosition::new(self.x as f64, self.y as f64).into(),
            size: LogicalSize::new(self.width as f64, self.height as f64).into(),
        })
    }
}

#[tauri::command]
pub async fn workspace_browser(
    app: AppHandle,
    id: String,
    action: String,
    address: String,
    bounds: Option<BrowserBounds>,
) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err("Invalid browser instance identifier".into());
    }
    let label = format!("workspace-browser-{id}");
    let existing = app.get_webview(&label);
    if action == "hide" || action == "close" {
        if let Some(view) = existing {
            if action == "close" {
                view.close()
            } else {
                view.hide()
            }
            .map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    if !matches!(action.as_str(), "open" | "layout") {
        let view = existing.ok_or("Open a browser page first")?;
        match action.as_str() {
            "back" => view.eval("history.back()"),
            "forward" => view.eval("history.forward()"),
            "reload" => view.reload(),
            "pick" => view.eval(format!("({})(path => location.assign('https://dom-path.invalid/?path=' + encodeURIComponent(path) + '&url=' + encodeURIComponent(location.href)))",include_str!("dom-picker.js"))),
            _ => return Err("Unknown browser action".into()),
        }.map_err(|e|e.to_string())?;
        if action == "pick" {
            view.set_focus().map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let bounds = bounds.ok_or("Missing browser panel bounds")?;
    let rect = bounds.rect()?;
    let browser = if action == "open" {
        let url = web_url(&address)?;
        let main = app.get_webview("main").ok_or("Agent window closed")?;
        let origin = main.url().map_err(|e| e.to_string())?.origin();
        if url.origin() == origin {
            return Err("The management page cannot be inspected".into());
        }
        if let Some(view) = existing {
            view.navigate(url).map_err(|e| e.to_string())?;
            view
        } else {
            let parent = main.window();
            let builder = WebviewBuilder::new(label, WebviewUrl::External(url.clone()))
                .on_page_load(move |view, payload| {
                    if payload.url() == &url
                        && matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                    {
                        if let Some(selector) = bounds
                            .selector
                            .as_ref()
                            .filter(|s| !s.is_empty() && s.len() <= 4096)
                        {
                            let literal = serde_json::Value::String(selector.clone());
                            let _ = view.eval(format!(
                                "({})({literal})",
                                include_str!("reveal-element.js")
                            ));
                        }
                    }
                })
                .incognito(true)
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .on_navigation(move |next| {
                    // The page receives no desktop IPC permissions. Treat the selector as untrusted text.
                    if next.host_str() == Some("dom-path.invalid") {
                        if let Some((_, path)) = next.query_pairs().find(|(k, _)| k == "path") {
                            if path.len() <= 4096 && !path.contains(char::is_control) {
                                let _ = main.emit_to(
                                    "main",
                                    "workspace-dom-path",
                                    (
                                        &id,
                                        path.as_ref(),
                                        next.query_pairs()
                                            .find(|(k, _)| k == "url")
                                            .map(|(_, value)| value.into_owned())
                                            .unwrap_or_default(),
                                    ),
                                );
                                let _ = main.set_focus();
                            }
                        }
                        return false;
                    }
                    next.origin() != origin && web_url(next.as_str()).is_ok()
                });
            parent
                .add_child(builder, rect.position, rect.size)
                .map_err(|e| format!("Embedding browser failed: {e}"))?
        }
    } else {
        existing.ok_or("Open a browser page first")?
    };
    browser.set_bounds(rect).map_err(|e| e.to_string())?;
    browser.show().map_err(|e| e.to_string())?;
    if action == "open" {
        browser.set_focus().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_accepts_web_pages_but_not_local_files_or_active_urls() {
        assert!(web_url("http://localhost:3000/demo").is_ok());
        assert!(web_url("https://example.org/").is_ok());
        for value in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,test",
            "https://user:password@example.org",
        ] {
            assert!(web_url(value).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn embedded_shell_accepts_input_in_project_and_tracks_resize() {
        use std::io::{Read, Write};
        let root = tempfile::tempdir().unwrap();
        let (mut shell, mut reader) = super::terminal::Shell::start(root.path(), 80, 24).unwrap();
        shell.resize(91, 27).unwrap();
        shell.input.write_all(b"pwd; stty size; exit\n").unwrap();
        let mut bytes = Vec::new();
        let _ = reader.read_to_end(&mut bytes);
        let output = String::from_utf8_lossy(&bytes);
        assert!(output.contains(root.path().file_name().unwrap().to_str().unwrap()));
        assert!(output.contains("27 91"));
    }

    #[test]
    fn terminal_requires_an_existing_absolute_directory() {
        assert!(directory(".").is_err());
        assert!(directory("ssh://box/repo").is_err());
        assert!(directory(env!("CARGO_MANIFEST_DIR")).is_ok());
    }
}
