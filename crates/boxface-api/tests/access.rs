//! `GET /v1/caller` and `GET /v1/access`: who the caller is, and the ways in the app says.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Request, StatusCode};
use boxface_api::{
    Access, Authority, Caller, Identity, IdentityError, ListenerIdentity, Step, Via, Way,
};
use boxface_core::{OwnerId, Principal, async_trait};
use http_body_util::BodyExt;
use serde_json::{Value, json};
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

/// One way in, for the caller it is asked for.
struct Ways;

#[async_trait]
impl Access for Ways {
    async fn ways(&self, caller: &Caller) -> Vec<Way> {
        vec![Way {
            name: "SSH tunnel".into(),
            state: format!("Open to {}.", caller.principal.owner),
            url: None,
            steps: vec![Step {
                text: "Forward a port.".into(),
                command: Some("ssh -N -L 8080:/run/boxface/api.sock host".into()),
            }],
        }]
    }
}

async fn get(router: Router, path: &str, identity: bool) -> (StatusCode, Option<Value>) {
    let mut request = Request::get(path).body(Body::empty()).unwrap();
    if identity {
        request
            .extensions_mut()
            .insert(ListenerIdentity(Arc::new(Alice)));
    }
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).ok())
}

#[tokio::test]
async fn the_caller_is_who_the_identity_says_and_how_they_came() {
    let (status, body) = get(boxface_api::caller(), "/v1/caller", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body.unwrap(),
        json!({
            "owner": "alice",
            "authority": "admin",
            "via": {"kind": "network", "network": "Tailscale", "login": "alice@github"},
        })
    );
}

#[tokio::test]
async fn the_ways_in_are_the_apps_for_the_caller() {
    let (status, body) = get(boxface_api::access(Arc::new(Ways)), "/v1/access", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body.unwrap(),
        json!({"ways": [{
            "name": "SSH tunnel",
            "state": "Open to alice.",
            "steps": [{"text": "Forward a port.", "command": "ssh -N -L 8080:/run/boxface/api.sock host"}],
        }]})
    );
}

#[tokio::test]
async fn neither_answers_a_caller_the_listener_does_not_recognise() {
    let (status, _) = get(boxface_api::caller(), "/v1/caller", false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get(boxface_api::access(Arc::new(Ways)), "/v1/access", false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
