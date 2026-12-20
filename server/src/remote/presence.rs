//! Answers Grok Build's remote control service in place of its own cloud relay.
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderName, HeaderValue, Request, Response},
    response::IntoResponse,
    routing::post,
    Router,
};
use prost::Message;

use super::relay::Relay;

pub(crate) const PATH: &str = "/aiserver.v1.RemoteAgentHostPresenceService/";
const TUNNEL_REVISIONS_HEADER: &str = "x-cursor-agent-host-tunnel-revisions";
/// `RemoteControlV2RegistrationState`; 1 is `NOT_ENROLLED`.
const ENABLED: i32 = 2;

#[derive(Clone, PartialEq, Message)]
struct UserSettings {
    #[prost(bool, optional, tag = "2")]
    automatic_registration_enabled: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
struct Policy {
    #[prost(bool, optional, tag = "1")]
    enabled: Option<bool>,
    #[prost(bool, optional, tag = "2")]
    automatic_registration_enabled: Option<bool>,
    #[prost(bool, optional, tag = "3")]
    available: Option<bool>,
    #[prost(bool, optional, tag = "4")]
    automatic_registration_released: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
struct UserSettingsResponse {
    #[prost(message, optional, tag = "1")]
    settings: Option<UserSettings>,
    #[prost(message, optional, tag = "2")]
    policy: Option<Policy>,
}

#[derive(Clone, PartialEq, Message)]
struct RegistrationState {
    #[prost(int32, tag = "1")]
    state: i32,
    #[prost(bool, optional, tag = "3")]
    has_enrollment_history: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
struct Enrollment {
    #[prost(uint64, tag = "1")]
    generation: u64,
}

pub(super) fn router(relay: Relay) -> Router {
    let settings = UserSettingsResponse {
        settings: Some(UserSettings {
            automatic_registration_enabled: Some(true),
        }),
        policy: Some(Policy {
            enabled: Some(true),
            automatic_registration_enabled: Some(true),
            available: Some(true),
            automatic_registration_released: Some(true),
        }),
    }
    .encode_to_vec();
    // No history is what makes Cursor register this computer by itself.
    let registration = RegistrationState {
        state: ENABLED,
        has_enrollment_history: Some(false),
    }
    .encode_to_vec();
    let enrollment = Enrollment { generation: 1 }.encode_to_vec();
    let mut router = Router::new();
    for (method, answer) in [
        ("GetRemoteControlV2UserSettings", settings.clone()),
        ("UpdateRemoteControlV2UserSettings", settings),
        ("GetSharedTargetRegistrationState", registration),
        ("EnableSharedTarget", enrollment),
        ("RevokeSharedTarget", Vec::new()),
        ("ListPendingControllerApprovals", Vec::new()),
        ("ListSharedTargets", Vec::new()),
        ("ListControllers", Vec::new()),
    ] {
        let answer = axum::body::Bytes::from(answer);
        router = router.route(&format!("{PATH}{method}"), post(move || unary(answer)));
    }
    router
        .route(&format!("{PATH}ConnectTarget"), post(connect))
        .with_state(relay)
}

async fn unary(answer: axum::body::Bytes) -> Response<Body> {
    let content_type = HeaderValue::from_static("application/proto");
    ([(header::CONTENT_TYPE, content_type)], answer).into_response()
}

fn wants_flow_control(headers: &HeaderMap) -> bool {
    headers
        .get_all(TUNNEL_REVISIONS_HEADER)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|token| token.trim() == "1")
}

async fn connect(State(relay): State<Relay>, request: Request<Body>) -> Response<Body> {
    let flow_control = wants_flow_control(request.headers());
    let outgoing = relay.accept(request.into_body().into_data_stream(), flow_control);
    (
        [
            (header::CONTENT_TYPE, "application/connect+proto"),
            (HeaderName::from_static("connect-accept-encoding"), "gzip"),
        ],
        Body::from_stream(outgoing),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    /// A Cursor that registered before reads this before it connects, and
    /// stays away for half an hour when told it is not registered.
    #[tokio::test]
    async fn a_restarted_cursor_is_told_this_computer_is_still_registered() {
        let request = Request::post(format!("{PATH}GetSharedTargetRegistrationState"))
            .body(Body::empty())
            .unwrap();
        let response = tower::ServiceExt::oneshot(router(Relay::default()), request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        // Field 1 is Cursor's own number for ENABLED, field 3 an explicit false.
        assert_eq!(body.as_ref(), [0x08, 2, 0x18, 0]);
    }

    #[derive(Clone, PartialEq, Message)]
    struct DecodedFrame {
        #[prost(string, tag = "1")]
        id: String,
        #[prost(string, tag = "2")]
        method: String,
        #[prost(bytes = "vec", tag = "3")]
        data: Vec<u8>,
        #[prost(int32, tag = "4")]
        kind: i32,
        #[prost(string, tag = "5")]
        error: String,
    }

    #[derive(Clone, PartialEq, Message)]
    struct DecodedTunnelSettings {
        #[prost(uint32, tag = "1")]
        protocol_revision: u32,
        #[prost(uint32, tag = "2")]
        initial_window_bytes: u32,
        #[prost(uint32, tag = "3")]
        initial_window_frames: u32,
        #[prost(bool, tag = "4")]
        pushes_controller_challenges_on_connect: bool,
    }

    #[derive(Clone, PartialEq, Message)]
    struct DecodedWindowUpdate {
        #[prost(uint32, tag = "1")]
        bytes: u32,
        #[prost(uint32, tag = "2")]
        frames: u32,
    }

    fn connect_frame(frame: &DecodedFrame) -> axum::body::Bytes {
        let payload = frame.encode_to_vec();
        let mut out = Vec::with_capacity(5 + payload.len());
        out.push(0);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&payload);
        out.into()
    }

    async fn next_connect_frame(
        stream: &mut (impl futures_util::Stream<Item = std::result::Result<axum::body::Bytes, axum::Error>>
                  + Unpin),
        buf: &mut Vec<u8>,
    ) -> DecodedFrame {
        use futures_util::StreamExt;
        loop {
            if buf.len() >= 5 {
                let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
                if buf.len() >= 5 + len {
                    let payload = buf[5..5 + len].to_vec();
                    buf.drain(..5 + len);
                    return DecodedFrame::decode(payload.as_slice()).unwrap();
                }
            }
            let chunk = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .expect("timed out waiting for tunnel frame")
                .expect("tunnel stream ended early")
                .unwrap();
            buf.extend_from_slice(&chunk);
        }
    }

    #[tokio::test]
    async fn grok_build_flow_controlled_tunnel_opens_with_tunnel_settings_before_heartbeat_and_grants_window_credits(
    ) {
        use futures_util::StreamExt;
        use tokio::sync::mpsc;
        use tokio_stream::wrappers::UnboundedReceiverStream;

        let relay = Relay::default();
        let (tx, rx) =
            mpsc::unbounded_channel::<std::result::Result<axum::body::Bytes, axum::Error>>();
        // Grok Build sends a heartbeat immediately as soon as ConnectTarget starts.
        tx.send(Ok(connect_frame(&DecodedFrame {
            id: "hb-1".into(),
            method: "/cursor.remote-agent-host/Heartbeat".into(),
            data: Vec::new(),
            kind: 1,
            error: String::new(),
        })))
        .unwrap();

        let request = Request::post(format!("{PATH}ConnectTarget"))
            .header("x-cursor-agent-host-tunnel-revisions", "0, 1")
            .body(Body::from_stream(UnboundedReceiverStream::new(rx)))
            .unwrap();
        let response = tower::ServiceExt::oneshot(router(relay.clone()), request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let mut incoming = response.into_body().into_data_stream();
        let mut buf = Vec::new();

        // Frame #0 MUST be TunnelSettings (kind=RESPONSE) before any heartbeat response.
        let first = next_connect_frame(&mut incoming, &mut buf).await;
        assert_eq!(first.kind, 2, "TunnelSettings must be RESPONSE");
        assert_eq!(first.method, "/cursor.remote-agent-host/TunnelSettings");
        let settings = DecodedTunnelSettings::decode(first.data.as_slice()).unwrap();
        assert_eq!(settings.protocol_revision, 1);
        assert!(settings.initial_window_bytes > 0);
        assert!(settings.initial_window_frames > 0);

        // Frame #1 is the heartbeat response.
        let second = next_connect_frame(&mut incoming, &mut buf).await;
        assert_eq!(second.kind, 2);
        assert_eq!(second.id, "hb-1");
        assert_eq!(second.method, "/cursor.remote-agent-host/Heartbeat");

        // Streaming responses must be replenished with matching WindowUpdate credits.
        let mut events = Box::pin(
            relay
                .stream::<_, crate::cursor::protocol::proto::agent::v1::AgentHostSessionEvent>(
                    "AttachSession",
                    &crate::cursor::protocol::proto::agent::v1::AttachAgentHostSessionRequest::default(),
                )
                .unwrap(),
        );
        let req = next_connect_frame(&mut incoming, &mut buf).await;
        assert_eq!(req.kind, 1);
        assert_eq!(req.method, "/agent.v1.AgentHostService/AttachSession");

        let event = crate::cursor::protocol::proto::agent::v1::AgentHostSessionEvent {
            event_id: 42,
            event: None,
        };
        let payload = event.encode_to_vec();
        tx.send(Ok(connect_frame(&DecodedFrame {
            id: req.id.clone(),
            method: String::new(),
            data: payload.clone(),
            kind: 2,
            error: String::new(),
        })))
        .unwrap();

        let update = next_connect_frame(&mut incoming, &mut buf).await;
        assert_eq!(update.kind, 2);
        assert_eq!(update.id, req.id);
        assert_eq!(update.method, "/cursor.remote-agent-host/WindowUpdate");
        let credit = DecodedWindowUpdate::decode(update.data.as_slice()).unwrap();
        assert_eq!(credit.bytes, payload.len() as u32);
        assert_eq!(credit.frames, 1);
        assert_eq!(events.next().await.unwrap().unwrap(), event);

        // Empty EOF response consumes 0 credits and must not emit a WindowUpdate.
        tx.send(Ok(connect_frame(&DecodedFrame {
            id: req.id.clone(),
            method: String::new(),
            data: Vec::new(),
            kind: 2,
            error: String::new(),
        })))
        .unwrap();
        assert!(events.next().await.is_none());
        drop(tx);
    }

    #[tokio::test]
    async fn legacy_tunnel_without_revisions_header_omits_flow_control_frames() {
        use tokio::sync::mpsc;
        use tokio_stream::wrappers::UnboundedReceiverStream;

        let relay = Relay::default();
        let (tx, rx) =
            mpsc::unbounded_channel::<std::result::Result<axum::body::Bytes, axum::Error>>();
        tx.send(Ok(connect_frame(&DecodedFrame {
            id: "hb-legacy".into(),
            method: "/cursor.remote-agent-host/Heartbeat".into(),
            data: Vec::new(),
            kind: 1,
            error: String::new(),
        })))
        .unwrap();

        let request = Request::post(format!("{PATH}ConnectTarget"))
            .body(Body::from_stream(UnboundedReceiverStream::new(rx)))
            .unwrap();
        let response = tower::ServiceExt::oneshot(router(relay), request)
            .await
            .unwrap();
        let mut incoming = response.into_body().into_data_stream();
        let mut buf = Vec::new();
        let first = next_connect_frame(&mut incoming, &mut buf).await;
        assert_eq!(first.id, "hb-legacy");
        assert_eq!(first.method, "/cursor.remote-agent-host/Heartbeat");
        drop(tx);
    }
}
