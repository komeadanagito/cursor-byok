//! Encodes the QueryOne reverse-tunnel protocol with distinct host and relay directions.
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Out {
    Ready {
        agent_activity: bool,
        machine_id: String,
        url: String,
    },
    HttpReq {
        id: String,
        method: &'static str,
        path: String,
        headers: Vec<(&'static str, String)>,
        body_b64: String,
    },
    WsOpen {
        id: String,
    },
    WsText {
        id: String,
        data: String,
    },
    WsClose {
        id: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Incoming {
    AgentActivity {
        #[serde(default)]
        rows: serde_json::Value,
    },
    HttpRes {
        id: String,
        #[serde(flatten)]
        reply: HttpReply,
    },
    WsText {
        id: String,
        data: String,
    },
    WsClose {
        id: String,
    },
}

#[derive(Deserialize)]
pub(crate) struct HttpReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
}
