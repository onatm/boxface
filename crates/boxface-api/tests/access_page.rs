//! The access page, through its router: what it shows, as a browser gets it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::sync::Arc;

use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Request, StatusCode, header};
use boxface_api::{
    Access, Authority, Caller, Identity, IdentityError, ListenerIdentity, Step, Via, Way,
};
use boxface_core::{OwnerId, Principal, async_trait};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// Every request is alice's, come over a tailnet.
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

/// One way in, ready, and one with a step left, whose text a page must escape.
struct Ways;

#[async_trait]
impl Access for Ways {
    async fn ways(&self, caller: &Caller) -> Vec<Way> {
        vec![
            Way {
                name: "Tailscale".into(),
                state: format!("Served on your tailnet, for {}.", caller.principal.owner),
                url: Some("https://box.example.ts.net".into()),
                steps: vec![Step {
                    text: "Point boxfacectl at it.".into(),
                    command: Some("boxfacectl init --url https://box.example.ts.net".into()),
                }],
            },
            Way {
                name: "SSH tunnel".into(),
                state: "From <any> computer.".into(),
                url: None,
                steps: vec![Step {
                    text: "Forward a port.".into(),
                    command: Some("ssh -N -L 8080:/run/boxface/api.sock <user>@<this host>".into()),
                }],
            },
        ]
    }
}

async fn get(identity: bool) -> (StatusCode, axum::http::HeaderMap, String) {
    let router = boxface_api::access_page(Arc::new(Ways));
    let mut request = Request::get("/access").body(Body::empty()).unwrap();
    if identity {
        request
            .extensions_mut()
            .insert(ListenerIdentity(Arc::new(Alice)));
    }
    let response = router.oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn it_shows_how_the_caller_came_and_each_way_in() {
    let (status, headers, body) = get(true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("You&#39;re connected over Tailscale, as alice@github."),
        "{body}"
    );
    assert!(
        body.contains("Served on your tailnet, for alice."),
        "{body}"
    );
    assert!(
        body.contains(r#"<a href="https://box.example.ts.net">"#),
        "{body}"
    );
    assert!(body.contains("<code>boxfacectl init --url https://box.example.ts.net</code>"));
    // Text from the app is escaped.
    assert!(body.contains("From &#60;any&#62; computer."), "{body}");
    assert!(
        body.contains("&#60;user&#62;@&#60;this host&#62;"),
        "{body}"
    );
    assert!(body.contains(r#"<a href="/secrets">Secrets</a>"#));
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .starts_with("default-src 'none'")
    );
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn without_an_identity_it_is_refused() {
    let (status, _, _) = get(false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
