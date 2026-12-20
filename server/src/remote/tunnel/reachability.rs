//! Probes the connected machine through its public route without using its bearer or following redirects.
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use url::Url;

use super::{http, Snapshot, Supervisor};
use crate::Result;

pub(super) const HEALTH_PATH: &str = "/.well-known/queryone/environment";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const INITIAL_DELAY: Duration = Duration::from_secs(3);
const RECHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);
const NETWORK_RECHECK_DELAY: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    NotLinked,
    ConnectorNotRunning,
    ConnectorNotReady,
    EdgeUnreachable,
    OriginUnreachable,
    DnsFailed,
    Timeout,
    Unauthorized,
    UnexpectedResponse,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Checking,
    Reachable,
    Unreachable,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Reachability {
    pub status: Availability,
    pub cause: Option<Cause>,
    pub checked_at_ms: Option<i64>,
}

impl Reachability {
    pub(super) fn checking() -> Self {
        Self {
            status: Availability::Checking,
            cause: None,
            checked_at_ms: None,
        }
    }

    pub(super) fn offline(cause: Cause) -> Self {
        Self {
            status: Availability::Unreachable,
            cause: Some(cause),
            checked_at_ms: None,
        }
    }
}

pub(super) type Probe = oneshot::Sender<()>;

pub(super) async fn monitor(
    mut snapshot: Snapshot,
    mut checks: mpsc::Receiver<Probe>,
    address: &str,
    id: &str,
    supervisor: &Supervisor,
) {
    // The monitor lives inside one connected attempt. Dropping it also drops slow checks,
    // so an old answer cannot overwrite a newer connection's reachability.
    let mut delay = INITIAL_DELAY;
    loop {
        let requested = tokio::select! {
            _ = tokio::time::sleep(delay) => None,
            signal = checks.recv() => signal,
        };
        snapshot.reachability = Reachability::checking();
        supervisor.publish(snapshot.clone()).await;
        let failure = match tokio::time::timeout(PROBE_TIMEOUT, probe(address, id)).await {
            Ok(Ok(())) => None,
            Ok(Err(cause)) => Some(cause),
            Err(_) => Some(Cause::Timeout),
        };
        delay = if failure.is_some() && delay != NETWORK_RECHECK_DELAY {
            NETWORK_RECHECK_DELAY
        } else {
            RECHECK_INTERVAL
        };
        snapshot.reachability = Reachability {
            status: if failure.is_some() {
                Availability::Unreachable
            } else {
                Availability::Reachable
            },
            cause: failure,
            checked_at_ms: Some(chrono::Utc::now().timestamp_millis()),
        };
        supervisor.publish(snapshot.clone()).await;
        if let Some(done) = requested {
            let _ = done.send(());
        }
        while let Ok(done) = checks.try_recv() {
            let _ = done.send(());
        }
    }
}

async fn probe(address: &str, id: &str) -> Result<(), Cause> {
    #[derive(Deserialize)]
    struct Descriptor {
        id: String,
    }
    let target =
        Url::parse(&format!("{address}{HEALTH_PATH}")).map_err(|_| Cause::UnexpectedResponse)?;
    let client = http::client(&target).map_err(|_| Cause::ConnectorNotReady)?;
    let response = client.get(target).send().await.map_err(|error| {
        if error.is_timeout() {
            Cause::Timeout
        } else if error.is_connect() {
            Cause::EdgeUnreachable
        } else {
            Cause::UnexpectedResponse
        }
    })?;
    match response.status().as_u16() {
        200 => {
            let result: Descriptor = http::json(response)
                .await
                .map_err(|_| Cause::UnexpectedResponse)?;
            if result.id == id {
                Ok(())
            } else {
                Err(Cause::UnexpectedResponse)
            }
        }
        401 | 403 => Err(Cause::Unauthorized),
        502 => Err(Cause::OriginUnreachable),
        503 => Err(Cause::ConnectorNotReady),
        408 | 504 => Err(Cause::Timeout),
        _ => Err(Cause::UnexpectedResponse),
    }
}
