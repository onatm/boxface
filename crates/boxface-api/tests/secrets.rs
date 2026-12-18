//! The secrets routes: a value goes in when a secret is made or replaced, and never comes out.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Method, Request, StatusCode, header};
use boxface_api::{Authority, Caller, Identity, IdentityError, ListenerIdentity};
use boxface_core::{OwnerId, Principal, async_trait};
use boxface_secrets::{KeyFile, Secrets};
use boxface_store::SqliteStore;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

/// Every request is alice's.
struct Alice;

#[async_trait]
impl Identity for Alice {
    async fn caller(&self, _: &Parts) -> Result<Option<Caller>, IdentityError> {
        Ok(Some(Caller {
            principal: alice(),
            authority: Authority::Owner,
            via: boxface_api::Via::Host,
        }))
    }
}

fn alice() -> Principal {
    Principal {
        owner: OwnerId::try_from("alice").unwrap(),
    }
}

struct Api {
    router: Router,
    secrets: Secrets,
    _dir: tempfile::TempDir,
}

async fn api() -> Api {
    let dir = tempfile::tempdir().unwrap();
    let keeper = KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let secrets = Secrets::new(SqliteStore::memory().await.unwrap(), keeper);
    Api {
        router: boxface_api::secrets(secrets.clone()),
        secrets,
        _dir: dir,
    }
}

impl Api {
    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path);
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let mut request = request.body(body).unwrap();
        request
            .extensions_mut()
            .insert(ListenerIdentity(Arc::new(Alice)));
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    /// What alice's `gh` gets for `variable`.
    async fn value(&self, variable: &str) -> Option<String> {
        let opened = self.secrets.opened(&alice()).await.unwrap();
        opened
            .everywhere
            .iter()
            .chain(opened.commands.values().flatten())
            .find(|given| given.variable.as_str() == variable)
            .map(|given| given.value.expose().to_owned())
    }
}

#[tokio::test]
async fn a_secret_is_made_and_its_value_replaced_and_neither_is_returned() {
    let api = api().await;
    let (status, body) = api
        .send(
            Method::POST,
            "/v1/secrets",
            Some(json!({"variable": "GH_TOKEN", "value": "ghp_first", "scope": {"only": ["gh"]}})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(!body.contains("ghp_first"), "{body}");
    let made: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(made["variable"], "GH_TOKEN");
    assert_eq!(made["scope"], json!({"only": ["gh"]}));
    assert_eq!(api.value("GH_TOKEN").await.as_deref(), Some("ghp_first"));

    // Making it again is refused, and keeps the value.
    let (status, body) = api
        .send(
            Method::POST,
            "/v1/secrets",
            Some(json!({"variable": "GH_TOKEN", "value": "ghp_typo", "scope": "everywhere"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("secret_exists"), "{body}");
    assert_eq!(api.value("GH_TOKEN").await.as_deref(), Some("ghp_first"));

    // Replacing the value keeps who gets it.
    let (status, body) = api
        .send(
            Method::PUT,
            "/v1/secrets/GH_TOKEN/value",
            Some(json!({"value": "ghp_second"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("ghp_second"), "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["scope"],
        json!({"only": ["gh"]})
    );
    assert_eq!(api.value("GH_TOKEN").await.as_deref(), Some("ghp_second"));

    let (status, body) = api.send(Method::GET, "/v1/secrets", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("ghp_"), "{body}");
}

#[tokio::test]
async fn a_value_for_no_secret_or_an_empty_one_is_refused() {
    let api = api().await;
    let (status, body) = api
        .send(
            Method::PUT,
            "/v1/secrets/NOPE/value",
            Some(json!({"value": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = api
        .send(
            Method::POST,
            "/v1/secrets",
            Some(json!({"variable": "EMPTY", "value": "", "scope": "everywhere"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(api.value("EMPTY").await, None);
}
