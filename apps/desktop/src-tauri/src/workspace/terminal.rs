//! Owns the local desktop Agent terminal and its interactive project shell.
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    path::Path,
    sync::Mutex,
};
use tauri::ipc::{JavaScriptChannelId, Response};

pub struct Shell {
    master: Box<dyn MasterPty + Send>,
    pub(super) input: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.max(2),
        rows: rows.max(1),
        ..Default::default()
    }
}

impl Shell {
    pub(super) fn start(
        path: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<(Self, Box<dyn Read + Send>), String> {
        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(|e| format!("Opening project PTY failed: {e}"))?;
        let mut command = CommandBuilder::new_default_prog();
        command.cwd(path);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("Opening terminal output failed: {e}"))?;
        let input = pair
            .master
            .take_writer()
            .map_err(|e| format!("Opening terminal input failed: {e}"))?;
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| format!("Starting project shell failed: {e}"))?;
        Ok((
            Self {
                master: pair.master,
                input,
                child,
            },
            reader,
        ))
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        self.master
            .resize(size(cols, rows))
            .map_err(|e| format!("Resizing project terminal failed: {e}"))
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Action {
    Open { path: String, cols: u16, rows: u16 },
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Close,
}

pub type Terminal = Mutex<std::collections::HashMap<String, Shell>>;

#[tauri::command]
pub async fn workspace_terminal(
    state: tauri::State<'_, Terminal>,
    id: String,
    request: Action,
    webview: tauri::Webview,
    output: Option<JavaScriptChannelId>,
) -> Result<Option<String>, String> {
    let mut slot = state
        .lock()
        .map_err(|_| "Project terminal state unavailable")?;
    match request {
        Action::Open { path, cols, rows } => {
            let channel = output
                .ok_or("Missing terminal output channel")?
                .channel_on::<_, Response>(webview);
            let (shell, mut reader) = Shell::start(super::directory(&path)?, cols, rows)?;
            let name = CommandBuilder::new_default_prog().get_shell();
            let label = Path::new(&name)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            slot.insert(id, shell);
            std::thread::spawn(move || {
                let mut buffer = [0; 16384];
                while let Ok(count) = reader.read(&mut buffer) {
                    if count == 0
                        || channel
                            .send(Response::new(buffer[..count].to_vec()))
                            .is_err()
                    {
                        break;
                    }
                }
                let _ = channel.send(Response::new(Vec::<u8>::new()));
            });
            return Ok(Some(label));
        }
        Action::Input { data } => slot
            .get_mut(&id)
            .ok_or("Project shell closed")?
            .input
            .write_all(data.as_bytes())
            .map_err(|e| format!("Writing terminal input failed: {e}"))?,
        Action::Resize { cols, rows } => slot
            .get(&id)
            .ok_or("Project shell closed")?
            .resize(cols, rows)?,
        Action::Close => {
            slot.remove(&id);
        }
    }
    Ok(None)
}
