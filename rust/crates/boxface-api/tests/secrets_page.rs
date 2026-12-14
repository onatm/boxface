//! The secrets page, through its router: forms posted as a browser posts them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Request, StatusCode, header};
use boxface_api::{Authority, Caller, Identity, IdentityError, ListenerIdentity};
use boxface_core::{OwnerId, Principal, async_trait};
use boxface_secrets::{KeyFile, Secrets};
use boxface_store::SqliteStore;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// Every request is alice's.
struct Alice;

#[async_trait]
impl Identity for Alice {
    async fn caller(&self, _: &Parts) -> Result<Option<Caller>, IdentityError> {
        Ok(Some(Caller {
            principal: alice(),
            authority: Authority::Owner,
        }))
    }
}

fn alice() -> Principal {
    Principal {
        owner: OwnerId::try_from("alice").unwrap(),
    }
}

struct Page {
    router: Router,
    secrets: Secrets,
    _dir: tempfile::TempDir,
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn page() -> Page {
    let dir = tempfile::tempdir().unwrap();
    let keeper = KeyFile::create(&dir.path().join("secrets.key")).unwrap();
    let secrets = Secrets::new(SqliteStore::memory().await.unwrap(), keeper);
    Page {
        router: boxface_api::secrets_page(secrets.clone()),
        secrets,
        _dir: dir,
    }
}

impl Page {
    async fn send(&self, request: Request<Body>) -> Answer {
        let mut request = request;
        request
            .extensions_mut()
            .insert(ListenerIdentity(Arc::new(Alice)));
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let location = headers
            .get(header::LOCATION)
            .map(|l| l.to_str().unwrap().to_owned());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        Answer {
            status,
            location,
            headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn get(&self) -> Answer {
        self.send(Request::get("/secrets").body(Body::empty()).unwrap())
            .await
    }

    /// A form posted from the page itself, as a browser says it.
    async fn post(&self, path: &str, form: &str) -> Answer {
        self.post_from(path, form, "same-origin").await
    }

    async fn post_from(&self, path: &str, form: &str, site: &str) -> Answer {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-site", site)
            .body(Body::from(form.to_owned()))
            .unwrap();
        self.send(request).await
    }

    /// What alice's programs get: `VARIABLE=value` for each command's and the session's.
    async fn given(&self) -> Vec<String> {
        let opened = self.secrets.opened(&alice()).await.unwrap();
        let mut given: Vec<String> = opened
            .commands
            .iter()
            .flat_map(|(command, list)| {
                list.iter()
                    .map(move |g| format!("{command}: {}={}", g.variable, g.value.expose()))
            })
            .chain(
                opened
                    .session
                    .iter()
                    .map(|g| format!("session: {}={}", g.variable, g.value.expose())),
            )
            .collect();
        given.sort();
        given
    }
}

#[tokio::test]
async fn a_secret_is_made_replaced_bound_and_removed_and_its_value_never_shown() {
    let page = page().await;
    let empty = page.get().await;
    assert_eq!(empty.status, StatusCode::OK);
    assert!(empty.body.contains("alice") && empty.body.contains("None yet."));

    let made = page
        .post(
            "/secrets",
            "name=github&value=ghp_first-0001&bindings=gh%3DGH_TOKEN%0D%0Asession%3DGITHUB_TOKEN",
        )
        .await;
    assert_eq!(made.status, StatusCode::SEE_OTHER, "{}", made.body);
    assert_eq!(
        made.location.as_deref(),
        Some("/secrets?done=saved&secret=github")
    );
    assert_eq!(
        page.given().await,
        [
            "gh: GH_TOKEN=ghp_first-0001",
            "session: GITHUB_TOKEN=ghp_first-0001"
        ]
    );
    let shown = page
        .send(
            Request::get("/secrets?done=saved&secret=github")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert!(shown.body.contains("Saved github."), "{}", shown.body);
    assert!(shown.body.contains("session=GITHUB_TOKEN\ngh=GH_TOKEN"));
    assert!(!shown.body.contains("ghp_first"));

    // The same name again is refused, keeping what was typed but the value.
    let again = page
        .post("/secrets", "name=github&value=ghp_other-0002&bindings=")
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert!(again.body.contains("github is saved already"));
    assert!(!again.body.contains("ghp_other"));
    assert!(page.given().await[0].ends_with("ghp_first-0001"));

    let replaced = page
        .post("/secrets/github/value", "value=ghp_second-0003")
        .await;
    assert_eq!(replaced.status, StatusCode::SEE_OTHER);
    assert_eq!(
        page.given().await,
        [
            "gh: GH_TOKEN=ghp_second-0003",
            "session: GITHUB_TOKEN=ghp_second-0003"
        ]
    );

    let bad = page
        .post(
            "/secrets/github/bindings",
            "bindings=gh%3DGH_TOKEN%0Agh+GH_TOKEN",
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert!(bad.body.contains("Bindings, line 2:"), "{}", bad.body);
    let bound = page
        .post("/secrets/github/bindings", "bindings=git%3DGH_TOKEN")
        .await;
    assert_eq!(bound.status, StatusCode::SEE_OTHER);
    assert_eq!(page.given().await, ["git: GH_TOKEN=ghp_second-0003"]);

    let unticked = page.post("/secrets/github/remove", "").await;
    assert_eq!(unticked.status, StatusCode::BAD_REQUEST);
    assert!(unticked.body.contains("Tick the box"));
    let removed = page.post("/secrets/github/remove", "confirm=on").await;
    assert_eq!(removed.status, StatusCode::SEE_OTHER);
    assert!(page.given().await.is_empty());
    let missing = page.post("/secrets/github/value", "value=x").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_form_from_another_site_changes_nothing() {
    let page = page().await;
    for site in ["cross-site", "same-site"] {
        let answer = page
            .post_from("/secrets", "name=github&value=stolen&bindings=", site)
            .await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{site}");
    }
    let by_origin = Request::post("/secrets")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::HOST, "box.example.ts.net")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from("name=github&value=stolen&bindings="))
        .unwrap();
    assert_eq!(page.send(by_origin).await.status, StatusCode::FORBIDDEN);
    assert!(page.secrets.secrets(&alice()).await.unwrap().is_empty());
}

#[tokio::test]
async fn what_is_typed_is_escaped_and_the_page_loads_nothing_from_elsewhere() {
    let page = page().await;
    let answer = page
        .post(
            "/secrets",
            "name=%3Cscript%3Ealert(1)%3C%2Fscript%3E&value=v&bindings=",
        )
        .await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert!(!answer.body.contains("<script>"), "{}", answer.body);
    assert!(answer.body.contains("&#60;script&#62;") || answer.body.contains("&lt;script&gt;"));

    let csp = answer.headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("form-action 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(answer.headers[header::REFERRER_POLICY], "no-referrer");

    let css = page
        .send(
            Request::get("/secrets/page.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(css.status, StatusCode::OK);
    assert!(
        css.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/css")
    );
}
