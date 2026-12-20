//! Exercises pairing, revocation and binding with a real device store.

use super::*;

async fn store() -> Store {
    let directory = tempfile::tempdir().unwrap().keep();
    let url = format!("sqlite://{}", directory.join("state.db").display());
    Store::connect(&url).await.unwrap()
}

async fn access() -> Access {
    let stop = CancellationToken::new();
    Access::open(store().await, stop).await.unwrap()
}

async fn paired(access: &Access, code: &str) -> Option<String> {
    access.pair(code, "  phone  ", None).await.unwrap()
}

async fn names(access: &Access) -> Vec<String> {
    let devices = access.store.remote_devices().await.unwrap();
    devices.into_iter().map(|device| device.name).collect()
}

#[tokio::test]
async fn a_pairing_code_admits_exactly_one_device() {
    let access = access().await;
    let code = access.new_pairing_code().await.code;
    let token = paired(&access, &code).await.unwrap();
    assert!(access.session(&token).await.is_some());
    assert_eq!(names(&access).await, ["phone"]);
    assert_eq!(paired(&access, &code).await, None);
}

#[tokio::test]
async fn a_wrong_guess_neither_pairs_nor_spoils_the_code() {
    let access = access().await;
    let code = access.new_pairing_code().await.code;
    assert_eq!(paired(&access, "guess").await, None);
    assert_eq!(paired(&access, "").await, None);
    assert!(paired(&access, &code).await.is_some());
}

#[tokio::test]
async fn expired_and_replaced_codes_do_not_pair() {
    let access = access().await;
    let old = access.new_pairing_code().await.code;
    let code = access.new_pairing_code().await.code;
    assert_eq!(paired(&access, &old).await, None);
    access.expire_pairing().await;
    assert_eq!(paired(&access, &code).await, None);
}

#[tokio::test]
async fn removing_a_device_ends_its_session_for_good_and_only_its_own() {
    let access = access().await;
    let mut tokens = Vec::new();
    for _ in 0..2 {
        let code = access.new_pairing_code().await.code;
        tokens.push(paired(&access, &code).await.unwrap());
    }
    let first = access.session(&tokens[0]).await.unwrap();
    let second = access.session(&tokens[1]).await.unwrap();
    let id = access.store.remote_devices().await.unwrap()[0].id.clone();
    assert!(access.remove(&id).await.unwrap());
    assert!(first.is_cancelled());
    assert!(access.session(&tokens[0]).await.is_none());
    assert!(!second.is_cancelled());
    assert!(!access.remove("missing").await.unwrap());
    let again = Access::open(access.store.clone(), CancellationToken::new());
    let again = again.await.unwrap();
    assert!(again.session(&tokens[0]).await.is_none());
    assert!(again.session(&tokens[1]).await.is_some());
}

#[tokio::test]
async fn turning_remote_control_off_ends_every_session_and_keeps_every_device() {
    let store = store().await;
    let stop = CancellationToken::new();
    let access = Access::open(store.clone(), stop.clone()).await.unwrap();
    let code = access.new_pairing_code().await.code;
    let token = paired(&access, &code).await.unwrap();
    let session = access.session(&token).await.unwrap();
    stop.cancel();
    assert!(session.is_cancelled());
    let again = Access::open(store, CancellationToken::new()).await.unwrap();
    assert!(!again.session(&token).await.unwrap().is_cancelled());
}

#[tokio::test]
async fn a_device_id_pairs_again_into_its_own_entry_not_a_new_one() {
    let access = access().await;
    let first = {
        let code = access.new_pairing_code().await.code;
        access
            .pair(&code, "phone", Some("install-1"))
            .await
            .unwrap()
            .unwrap()
    };
    let second = {
        let code = access.new_pairing_code().await.code;
        access
            .pair(&code, "phone", Some("install-1"))
            .await
            .unwrap()
            .unwrap()
    };
    let devices = access.store.remote_devices().await.unwrap();
    assert_eq!(devices.len(), 1);
    assert_ne!(first, second);
    // The token of before is retired: only the newest of one device enters.
    assert!(access.session(&first).await.is_none());
    assert!(access.session(&second).await.is_some());
}

#[tokio::test]
async fn different_device_ids_stay_apart_and_a_missing_one_pairs_new() {
    let access = access().await;
    for device in [Some("install-1"), Some("install-2"), None] {
        let code = access.new_pairing_code().await.code;
        assert!(access.pair(&code, "phone", device).await.unwrap().is_some());
    }
    assert_eq!(access.store.remote_devices().await.unwrap().len(), 3);
}

#[tokio::test]
async fn no_token_itself_is_kept() {
    let access = access().await;
    let code = access.new_pairing_code().await.code;
    let token = paired(&access, &code).await.unwrap();
    let devices = access.store.remote_devices().await.unwrap();
    let written = serde_json::to_string(&devices).unwrap();
    assert!(!written.contains(&token));
}

#[tokio::test]
async fn a_short_pairing_code_can_be_entered_in_groups_and_redeemed_only_once() {
    let access = access().await;
    let code = access.new_pairing_code().await.code;
    assert_eq!(code.len(), 12);
    assert!(code
        .chars()
        .all(|ch| "23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(ch)));
    let typed = format!("{}-{} {}", &code[..4], &code[4..8], &code[8..]).to_lowercase();
    let (first, second) = tokio::join!(paired(&access, &typed), paired(&access, &typed));
    assert_ne!(first.is_some(), second.is_some());
    assert_eq!(paired(&access, &code).await, None);
}

#[tokio::test]
async fn failed_repair_keeps_the_previous_device_live_and_the_grant_retryable() {
    let access = access().await;
    let code = access.new_pairing_code().await.code;
    let old = access
        .pair(&code, "old", Some("device"))
        .await
        .unwrap()
        .unwrap();
    let live = access.session(&old).await.unwrap();
    sqlx::query("CREATE TRIGGER reject_devices BEFORE UPDATE OF value_json ON service_settings WHEN OLD.setting_key='remote_devices' BEGIN SELECT RAISE(ABORT, 'read only'); END")
            .execute(access.store.pool()).await.unwrap();
    let new_code = access.new_pairing_code().await.code;
    assert!(access.pair(&new_code, "new", Some("device")).await.is_err());
    assert!(!live.is_cancelled());
    assert_eq!(names(&access).await, ["old"]);
    assert!(access.session(&old).await.is_some());
    sqlx::query("DROP TRIGGER reject_devices")
        .execute(access.store.pool())
        .await
        .unwrap();
    assert!(access
        .pair(&new_code, "new", Some("device"))
        .await
        .unwrap()
        .is_some());
    assert!(live.is_cancelled());
    assert_eq!(names(&access).await, ["new"]);
}

#[tokio::test]
async fn approving_one_device_does_not_grant_the_other_and_claims_are_single_use() {
    let access = access().await;
    let a = access.request("phone", Some("alice")).await.unwrap();
    let b = access.request("tablet", Some("bob")).await.unwrap();
    let summary = access.summary().await;
    assert_eq!(summary.approvals.len(), 2);
    assert_ne!(a.code, b.code);
    assert!(!serde_json::to_string(&summary.approvals)
        .unwrap()
        .contains(&a.claim));
    assert!(matches!(
        access.claim(&a.claim, false).await.unwrap(),
        Claim::Waiting
    ));
    assert!(!access.decide("wrong", true).await);
    assert!(access.decide(&summary.approvals[0].id, true).await);
    assert!(!access.decide(&summary.approvals[0].id, true).await);
    assert!(access.decide(&summary.approvals[1].id, false).await);
    assert!(matches!(
        access.claim(&b.claim, false).await.unwrap(),
        Claim::Denied
    ));
    assert!(matches!(
        access.claim(&a.code, false).await.unwrap(),
        Claim::Gone
    ));
    let (one, two) = tokio::join!(access.claim(&a.claim, false), access.claim(&a.claim, false));
    assert!(matches!(
        (one.unwrap(), two.unwrap()),
        (Claim::Paired(_), Claim::Gone) | (Claim::Gone, Claim::Paired(_))
    ));
    assert_eq!(names(&access).await, ["phone"]);
    assert!(access.summary().await.approvals.is_empty());
}

#[tokio::test]
async fn a_cancelled_request_cannot_be_approved_or_reused_after_a_disconnect() {
    let access = access().await;
    let a = access.request("phone", Some("alice")).await.unwrap();
    let id = &access.summary().await.approvals[0].id;
    assert!(matches!(
        access.claim(&a.claim, true).await.unwrap(),
        Claim::Gone
    ));
    assert!(!access.decide(id, true).await);
    let b = access.request("tablet", Some("bob")).await.unwrap();
    let code = access.new_pairing_code().await.code;
    assert!(
        access
            .decide(&access.summary().await.approvals[0].id, true)
            .await
    );
    access.clear_pending().await;
    assert!(matches!(
        access.claim(&b.claim, false).await.unwrap(),
        Claim::Gone
    ));
    assert!(paired(&access, &code).await.is_none());
    assert!(names(&access).await.is_empty());
}

#[tokio::test]
async fn only_live_connections_count_as_online_and_the_last_tab_can_leave() {
    let access = access().await;
    let code = access.new_pairing_code().await.code;
    let token = paired(&access, &code).await.unwrap();
    assert!(!access.summary().await.devices[0].online);
    let first = access.session(&token).await.unwrap();
    let second = access.session(&token).await.unwrap();
    drop(first);
    assert!(access.summary().await.devices[0].online);
    drop(second);
    assert!(!access.summary().await.devices[0].online);
}

#[tokio::test]
async fn replacing_a_binding_and_forgetting_its_devices_commit_together() {
    let access = access().await;
    let initial = crate::store::WebTunnelSettings {
        server_url: "https://relay.test".into(),
        email: "alice@example.com".into(),
        machine_id: "alice".into(),
        token: "first".into(),
    };
    access.bind(&initial, None).await.unwrap();
    let generation = access.generation().await;
    let code = access.new_pairing_code().await.code;
    let token = paired(&access, &code).await.unwrap();
    let first = access.session(&token).await.unwrap();
    let rotated = crate::store::WebTunnelSettings {
        token: "second".into(),
        ..initial.clone()
    };
    access.bind(&rotated, None).await.unwrap();
    assert!(!generation.is_cancelled());
    assert!(!first.is_cancelled());
    let changed = crate::store::WebTunnelSettings {
        email: "bob@example.com".into(),
        ..initial
    };
    sqlx::query("CREATE TRIGGER reject_unbind BEFORE DELETE ON service_settings WHEN OLD.setting_key='remote_devices' BEGIN SELECT RAISE(ABORT, 'read only'); END")
            .execute(access.store.pool()).await.unwrap();
    assert!(access.bind(&changed, None).await.is_err());
    assert!(!generation.is_cancelled());
    assert!(!first.is_cancelled());
    assert_eq!(access.store.web_tunnel_settings().await.unwrap(), rotated);
    sqlx::query("DROP TRIGGER reject_unbind")
        .execute(access.store.pool())
        .await
        .unwrap();
    access.bind(&changed, None).await.unwrap();
    assert!(generation.is_cancelled());
    assert!(!access.generation().await.is_cancelled());
    assert!(first.is_cancelled());
    let again = Access::open(access.store.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert!(again.session(&token).await.is_none());
    assert!(names(&again).await.is_empty());
}

#[tokio::test]
async fn expired_approvals_vanish_and_a_stale_revoke_cannot_cancel_a_new_link() {
    let access = access().await;
    let pending = access.request("phone", None).await.unwrap();
    let approval_id = access.summary().await.approvals[0].id.clone();
    let old = access.new_pairing_code().await;
    access.expire_pairing().await;
    assert!(access.summary().await.approvals.is_empty());
    assert!(access.summary().await.pairing.is_none());
    assert!(!access.decide(&approval_id, true).await);
    assert!(matches!(
        access.claim(&pending.claim, false).await.unwrap(),
        Claim::Gone
    ));
    let new = access.new_pairing_code().await;
    assert!(!access.revoke(&old.pairing.id).await);
    assert_eq!(access.summary().await.pairing.unwrap().id, new.pairing.id);
    assert!(access.revoke(&new.pairing.id).await);
    assert!(paired(&access, &new.code).await.is_none());
}

#[tokio::test]
async fn a_flood_of_unsolicited_requests_cannot_overflow_the_approval_list_or_block_a_qr() {
    let access = access().await;
    for _ in 0..10 {
        assert!(access.request("device", None).await.is_some());
    }
    assert!(access.request("another", None).await.is_none());
    let qr = access.new_pairing_code().await;
    assert!(paired(&access, &qr.code).await.is_some());
}

#[tokio::test]
async fn signed_pairing_consumes_one_receipt_and_unlink_removes_the_grant_on_disk() {
    use crate::store::{now_ms, HostRequestStatus, RemoteHostRequest, WebTunnelSettings};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.db");
    // An optional SQLite backup exercises the same path against a populated database.
    // The input is only ever copied, including when a developer passes a live path.
    if let Some(source) = std::env::var_os("QUERYONE_TEST_SQLITE_BACKUP") {
        std::fs::copy(source, &path).unwrap();
    }
    let url = format!("sqlite://{}", path.display());
    let store = Store::connect(&url).await.unwrap();
    async fn measure(store: &Store, path: &std::path::Path, stage: &str) {
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(store.pool())
            .await
            .unwrap();
        let counts = sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT count(*), count(*) FILTER (WHERE setting_key = 'remote_host_request'), \
             count(*) FILTER (WHERE setting_key = 'remote_devices') FROM service_settings",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        let bytes = path.metadata().unwrap().len();
        eprintln!(
            "{stage} bytes={bytes} settings={} receipts={} device_lists={}",
            counts.0, counts.1, counts.2
        );
    }
    measure(&store, &path, "before").await;
    let access = Access::open(store.clone(), CancellationToken::new())
        .await
        .unwrap();
    let settings = WebTunnelSettings {
        server_url: "https://relay.example.invalid".into(),
        machine_id: "test-machine".into(),
        token: "sample".into(),
        email: "owner@example.invalid".into(),
    };
    let request = RemoteHostRequest {
        server_url: settings.server_url.clone(),
        request_id: uuid::Uuid::new_v4().to_string(),
        code: "TEST-CODE".into(),
        email: "o***@example.invalid".into(),
        status: HostRequestStatus::Approved,
        expires_at_ms: now_ms() + 60_000,
    };
    store.set_host_request(&request).await.unwrap();
    measure(&store, &path, "approval").await;
    access.bind(&settings, Some(&request)).await.unwrap();
    let code = access.new_pairing_code().await.code;
    let token = paired(&access, &code).await.unwrap();
    assert_eq!(
        store.host_request().await.unwrap().unwrap().status,
        HostRequestStatus::Linked
    );
    measure(&store, &path, "paired").await;
    let replacement = WebTunnelSettings {
        machine_id: "different".into(),
        ..settings.clone()
    };
    assert!(access.bind(&replacement, Some(&request)).await.is_err());
    assert!(access.session(&token).await.is_some());
    assert_eq!(store.web_tunnel_settings().await.unwrap(), settings);
    measure(&store, &path, "replay_rolled_back").await;
    access
        .bind(&WebTunnelSettings::default(), None)
        .await
        .unwrap();
    store.pool().close().await;
    let reopened = Store::connect(&url).await.unwrap();
    assert!(reopened.remote_devices().await.unwrap().is_empty());
    assert!(reopened.host_request().await.unwrap().is_none());
    assert!(!reopened.web_tunnel_settings().await.unwrap().is_bound());
    measure(&reopened, &path, "after_restart").await;
    reopened.pool().close().await;
}
