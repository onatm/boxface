//! Another site's pages are refused on every guarded route, before any identity is asked;
//! this site's pages and clients that aren't browsers pass.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::sync::Arc;

use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Request, StatusCode, header};
use boxface_api::{Authority, Caller, Identity, IdentityError, ListenerIdentity, Via};
use boxface_core::{Limits, OwnerId, Principal, async_trait};
use tower::ServiceExt;

/// Every request is alice's, as tailscaled would vouch for any request from her devices.
struct Alice;

#[async_trait]
impl Identity for Alice {
    async fn caller(&self, _: &Parts) -> Result<Option<Caller>, IdentityError> {
        Ok(Some(Caller {
            principal: Principal {
                owner: OwnerId::try_from("alice").unwrap(),
            },
            authority: Authority::Admin,
            via: Via::Network {
                network: "Tailscale".into(),
                login: "alice@github".into(),
            },
        }))
    }
}

async fn status(request: axum::http::request::Builder) -> StatusCode {
    let mut request = request
        .header(header::HOST, "box.example.ts.net")
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ListenerIdentity(Arc::new(Alice)));
    let router = boxface_api::host(Limits::default());
    router.oneshot(request).await.unwrap().status()
}

fn capabilities() -> axum::http::request::Builder {
    Request::get("/v1/capabilities")
}

#[tokio::test]
async fn another_sites_page_is_refused() {
    let form = Request::post("/v1/capabilities").header("sec-fetch-site", "cross-site");
    assert_eq!(status(form).await, StatusCode::FORBIDDEN);
    let fetch = capabilities()
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "cors");
    assert_eq!(status(fetch).await, StatusCode::FORBIDDEN);
    // A WebSocket handshake, from a browser that sends only Origin.
    let websocket = capabilities()
        .header(header::ORIGIN, "https://evil.example")
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket");
    assert_eq!(status(websocket).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn this_sites_pages_and_other_clients_pass() {
    assert_eq!(status(capabilities()).await, StatusCode::OK);
    let page = capabilities().header("sec-fetch-site", "same-origin");
    assert_eq!(status(page).await, StatusCode::OK);
    let origin = capabilities().header(header::ORIGIN, "https://box.example.ts.net");
    assert_eq!(status(origin).await, StatusCode::OK);
}

/// What `tailscale serve` sends a Unix socket: `Host: localhost`, and the host the browser
/// asked in `X-Forwarded-Host`.
#[tokio::test]
async fn behind_tailscale_serve_the_forwarded_host_is_the_one_asked() {
    let websocket = |origin| {
        Request::get("/v1/capabilities")
            .header(header::ORIGIN, origin)
            .header("x-forwarded-host", "box.example.ts.net")
            .header(header::CONNECTION, "upgrade")
            .header(header::UPGRADE, "websocket")
    };
    let mut ours = websocket("https://box.example.ts.net")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .unwrap();
    ours.extensions_mut()
        .insert(ListenerIdentity(Arc::new(Alice)));
    let answer = boxface_api::host(Limits::default())
        .oneshot(ours)
        .await
        .unwrap();
    assert_ne!(answer.status(), StatusCode::FORBIDDEN);
    let mut theirs = websocket("https://evil.example")
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .unwrap();
    theirs
        .extensions_mut()
        .insert(ListenerIdentity(Arc::new(Alice)));
    let answer = boxface_api::host(Limits::default())
        .oneshot(theirs)
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
}
