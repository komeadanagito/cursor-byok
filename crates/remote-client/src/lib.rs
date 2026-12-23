//! Serves the bundled QueryOne × T3 Code Agent workspace through desktop and mobile entry points.
#[cfg(test)]
mod tests;

use axum::{http::header, response::IntoResponse, routing::get, Router};
use include_dir::{include_dir, Dir};

static APP: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/app");
static WEB: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/web");
static CLOUD: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/cloud");
type Asset = (&'static str, &'static str, &'static [u8]);

const CLOUD_ICONS: [Asset; 2] = [
    (
        "icon-256.png",
        "image/png",
        include_bytes!("../../../apps/desktop/src-tauri/icons/linux-256x256.png"),
    ),
    (
        "icon-512.png",
        "image/png",
        include_bytes!("../../../apps/desktop/src-tauri/icons/linux-512x512.png"),
    ),
];

pub fn files() -> impl Iterator<Item = Asset> {
    walk(&APP)
}

fn walk(dir: &'static Dir<'static>) -> Box<dyn Iterator<Item = Asset>> {
    let files = dir.files().filter_map(|file| {
        let path = file.path().to_str()?;
        let mime = match path {
            "index.html" => "text/html; charset=utf-8",
            "manifest.webmanifest" => "application/manifest+json; charset=utf-8",
            _ if path.ends_with(".css") => "text/css; charset=utf-8",
            _ if path.ends_with(".js") => "text/javascript; charset=utf-8",
            _ if path.ends_with(".svg") => "image/svg+xml; charset=utf-8",
            _ if path.ends_with(".png") => "image/png",
            _ if path.ends_with(".woff2") => "font/woff2",
            _ => return None,
        };
        Some((path, mime, file.contents()))
    });
    Box::new(files.chain(dir.dirs().flat_map(walk)))
}

pub fn assets<S: Clone + Send + Sync + 'static>(desktop: bool) -> Router<S> {
    let mut router = Router::new();
    for (name, content_type, body) in files() {
        let path = if !desktop && name == "index.html" {
            "/".to_owned()
        } else {
            format!("/{name}")
        };
        router = router.route(
            &path,
            get(move || async move { asset(content_type, body, desktop) }),
        );
    }
    router
}

/// Account sign-in lives at the relay origin and never loads the machine session client.
pub fn cloud<S: Clone + Send + Sync + 'static>() -> Router<S> {
    let shared = walk(&WEB)
        .chain(CLOUD_ICONS)
        .filter(|(name, ..)| matches!(*name, "style.css" | "icon-256.png" | "dom.js"));
    let mut router = Router::new();
    for (name, mime, body) in walk(&CLOUD).chain(shared) {
        let path = if name == "index.html" {
            "/".to_owned()
        } else {
            format!("/connect/{name}")
        };
        router = router.route(&path, get(move || async move { asset(mime, body, false) }));
    }
    router
}

pub fn asset(content_type: &'static str, body: &'static [u8], desktop: bool) -> impl IntoResponse {
    let (ancestors, referrer, connect) = if desktop {
        ("'self'", "same-origin", "'self' ws://127.0.0.1:*")
    } else {
        ("'none'", "no-referrer", "'self'")
    };
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::REFERRER_POLICY, referrer.to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (
                header::CONTENT_SECURITY_POLICY,
                format!(
                    "default-src 'none'; script-src 'self'; manifest-src 'self'; worker-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; connect-src {connect}; \
                 frame-src {ancestors}; base-uri 'none'; form-action 'none'; frame-ancestors {ancestors}"
                ),
            ),
        ],
        body,
    )
}
