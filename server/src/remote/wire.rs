//! Carries a remote browser session's messages over WebSocket or reverse tunnel.
use axum::extract::ws::{Message, WebSocket};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{Error, Result};

/// A browser session multiplexed over the outbound reverse-tunnel WebSocket.
pub(super) struct TunnelWire {
    pub tx: mpsc::Sender<String>,
    pub rx: mpsc::Receiver<String>,
}

pub(super) enum Wire {
    Browser(Box<WebSocket>),
    Tunnel(TunnelWire),
}

impl Wire {
    /// `None` once the browser is gone. Safe to cancel.
    pub async fn receive(&mut self) -> Option<String> {
        match self {
            Self::Browser(socket) => loop {
                match socket.recv().await?.ok()? {
                    Message::Text(text) => return Some(text.to_string()),
                    Message::Close(_) => return None,
                    _ => {}
                }
            },
            Self::Tunnel(wire) => wire.rx.recv().await,
        }
    }

    pub async fn send(&mut self, message: Value) -> Result<()> {
        let message = message.to_string();
        match self {
            Self::Browser(socket) => socket.send(Message::text(message)).await.map_err(lost),
            Self::Tunnel(wire) => wire.tx.send(message).await.map_err(lost),
        }
    }

    /// A tunneled connection keeps itself up at the transport layer.
    pub async fn ping(&mut self) -> Result<()> {
        match self {
            Self::Browser(socket) => socket
                .send(Message::Ping(Default::default()))
                .await
                .map_err(lost),
            Self::Tunnel(_) => Ok(()),
        }
    }
}

fn lost(error: impl std::fmt::Display) -> Error {
    Error::Provider(format!("remote browser connection: {error}"))
}
