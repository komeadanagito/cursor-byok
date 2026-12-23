//! Checks the asset boundary and the framing rules at both workspace entry points.
use super::*;
use axum::{body::Body, http::Request};
use tower::ServiceExt;

#[tokio::test]
async fn every_client_module_is_available_on_both_origins_without_exposing_the_api() {
    for desktop in [true, false] {
        let router = assets::<()>(desktop);
        let get = |path: &str| {
            router
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
        };
        for (name, mime, text) in files() {
            assert!(!text.is_empty());
            let path = if name == "index.html" && !desktop {
                "/".to_owned()
            } else {
                format!("/{name}")
            };
            let response = get(&path).await.unwrap();
            assert_eq!(response.status(), 200, "{path}");
            assert_eq!(response.headers()["content-type"], mime);
            let policy = response.headers()["content-security-policy"]
                .to_str()
                .unwrap();
            assert!(policy.contains(if desktop {
                "frame-ancestors 'self'"
            } else {
                "frame-ancestors 'none'"
            }));
            assert_eq!(policy.contains("frame-src 'self'"), desktop);
            assert!(policy.contains("img-src 'self' blob:"));
        }
        for path in ["/api/file", "/api/pair", "/ws", "/.env", "/src/lib.rs"] {
            assert_eq!(get(path).await.unwrap().status(), 404);
        }
        assert_eq!(get("/cursor.svg").await.unwrap().status(), 200);
        assert_eq!(get("/antigravity.svg").await.unwrap().status(), 200);
    }
}

#[tokio::test]
async fn relay_home_has_an_isolated_entry_point_and_no_machine_or_auth_api() {
    let router = cloud::<()>();
    for path in [
        "/",
        "/connect/style.css",
        "/connect/cloud.js",
        "/connect/cloud.css",
        "/connect/icon-256.png",
    ] {
        let response = router
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert!(response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'"));
    }
    for path in ["/connect/app.js", "/m/abc/", "/api/cloud/session", "/ws"] {
        let response = router
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), 404, "{path}");
    }
}
