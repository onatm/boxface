//! The secrets page: where the caller enters their secrets' values, in a browser, and binds
//! and removes them. Plain HTML forms and no JavaScript; a value is never shown back.

use askama::Template;
use axum::extract::rejection::FormRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use boxface_secrets::{Binding, Bindings, Secret, SecretName, SecretValue, Secrets, SecretsError};
use serde::Deserialize;

use crate::Caller;

pub(super) fn router(secrets: Secrets) -> Router {
    Router::new()
        .route("/secrets", get(page).post(create))
        .route("/secrets/page.css", get(stylesheet))
        .route("/secrets/{name}/value", post(replace))
        .route("/secrets/{name}/bindings", post(bind))
        .route("/secrets/{name}/remove", post(remove))
        .with_state(secrets)
        .layer(middleware::from_fn(same_origin))
        .layer(middleware::from_fn(protect))
}

/// The page, as it is rendered.
#[derive(Template)]
#[template(path = "secrets.html")]
struct Page {
    owner: String,
    notice: Option<String>,
    error: Option<String>,
    draft: Draft,
    secrets: Vec<Shown>,
}

/// What the new-secret form keeps after a refusal: never the value.
#[derive(Default)]
struct Draft {
    name: String,
    bindings: String,
}

/// A saved secret, as the page shows it.
struct Shown {
    name: String,
    updated: String,
    bindings: String,
    rows: usize,
}

impl From<Secret> for Shown {
    fn from(secret: Secret) -> Self {
        let bindings = typed(&secret.bindings);
        Self {
            rows: secret.bindings.len().clamp(1, 8),
            name: secret.name.to_string(),
            updated: secret.updated_at.strftime("%Y-%m-%d %H:%M UTC").to_string(),
            bindings,
        }
    }
}

/// Bindings as they are typed: one `CONSUMER=VARIABLE` a line.
fn typed(bindings: &Bindings) -> String {
    bindings
        .iter()
        .map(|b| format!("{}={}", b.consumer, b.variable))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What was just done, said once the page is loaded again.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Done {
    Saved,
    Replaced,
    Bound,
    Removed,
}

#[derive(Deserialize)]
struct Said {
    done: Option<Done>,
    secret: Option<String>,
}

#[derive(Deserialize)]
struct NewSecret {
    name: String,
    value: String,
    bindings: String,
}

#[derive(Deserialize)]
struct NewValue {
    value: String,
}

#[derive(Deserialize)]
struct NewBindings {
    bindings: String,
}

#[derive(Deserialize)]
struct Removal {
    confirm: Option<String>,
}

/// A request the page refuses, shown on it with its status.
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    message: String,
}

impl Refusal {
    fn bad(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
}

impl From<SecretsError> for Refusal {
    fn from(error: SecretsError) -> Self {
        let status = match &error {
            SecretsError::NoSuchSecret(_) => StatusCode::NOT_FOUND,
            SecretsError::BindingTaken(_) => StatusCode::CONFLICT,
            // The keeper's and the store's details stay in the server's log.
            _ => {
                tracing::error!(%error, "a secrets page request failed");
                return Self {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    message: "The server failed; its log says why.".into(),
                };
            }
        };
        Self {
            status,
            message: error.to_string(),
        }
    }
}

impl From<FormRejection> for Refusal {
    fn from(rejection: FormRejection) -> Self {
        Self::bad(rejection.body_text())
    }
}

async fn page(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Query(said): Query<Said>,
) -> Response {
    let notice = match (said.done, said.secret.map(SecretName::try_from)) {
        (Some(done), Some(Ok(name))) => Some(match done {
            Done::Saved => format!("Saved {name}."),
            Done::Replaced => format!("Replaced {name}'s value."),
            Done::Bound => format!("Saved {name}'s bindings."),
            Done::Removed => format!("Removed {name}."),
        }),
        _ => None,
    };
    render(
        &secrets,
        &caller,
        StatusCode::OK,
        notice,
        None,
        Draft::default(),
    )
    .await
}

async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../templates/secrets.css"),
    )
}

/// Makes a secret; one that is there already is refused, so a typo never replaces another's
/// value.
async fn create(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    form: Result<Form<NewSecret>, FormRejection>,
) -> Response {
    let form = match form {
        Ok(Form(form)) => form,
        Err(rejection) => {
            return refused(&secrets, &caller, rejection.into(), Draft::default()).await;
        }
    };
    let draft = Draft {
        name: form.name.clone(),
        bindings: form.bindings.clone(),
    };
    match made(&secrets, &caller, form).await {
        Ok(name) => done(Done::Saved, &name),
        Err(refusal) => refused(&secrets, &caller, refusal, draft).await,
    }
}

async fn made(secrets: &Secrets, caller: &Caller, form: NewSecret) -> Result<SecretName, Refusal> {
    let name = SecretName::try_from(form.name).map_err(|e| Refusal::bad(e.to_string()))?;
    let value = SecretValue::try_from(form.value).map_err(|e| Refusal::bad(e.to_string()))?;
    let bindings = parsed(&form.bindings)?;
    match secrets.secret(&caller.principal, &name).await {
        Ok(_) => {
            return Err(Refusal {
                status: StatusCode::CONFLICT,
                message: format!("{name} is saved already: replace its value below."),
            });
        }
        Err(SecretsError::NoSuchSecret(_)) => {}
        Err(error) => return Err(error.into()),
    }
    secrets
        .save(&caller.principal, &name, &value, &bindings)
        .await?;
    Ok(name)
}

/// Replaces a secret's value, keeping its bindings.
async fn replace(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    form: Result<Form<NewValue>, FormRejection>,
) -> Response {
    let replaced = async {
        let name = named(raw)?;
        let Form(form) = form?;
        let value = SecretValue::try_from(form.value).map_err(|e| Refusal::bad(e.to_string()))?;
        let secret = secrets.secret(&caller.principal, &name).await?;
        secrets
            .save(&caller.principal, &name, &value, &secret.bindings)
            .await?;
        Ok::<_, Refusal>(name)
    };
    match replaced.await {
        Ok(name) => done(Done::Replaced, &name),
        Err(refusal) => refused(&secrets, &caller, refusal, Draft::default()).await,
    }
}

/// Replaces a secret's bindings, keeping its value.
async fn bind(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    form: Result<Form<NewBindings>, FormRejection>,
) -> Response {
    let bound = async {
        let name = named(raw)?;
        let Form(form) = form?;
        let bindings = parsed(&form.bindings)?;
        secrets.bind(&caller.principal, &name, &bindings).await?;
        Ok::<_, Refusal>(name)
    };
    match bound.await {
        Ok(name) => done(Done::Bound, &name),
        Err(refusal) => refused(&secrets, &caller, refusal, Draft::default()).await,
    }
}

/// Removes a secret, once its box is ticked.
async fn remove(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    form: Result<Form<Removal>, FormRejection>,
) -> Response {
    let removed = async {
        let name = named(raw)?;
        let Form(form) = form?;
        if form.confirm.is_none() {
            return Err(Refusal::bad(format!("Tick the box to remove {name}.")));
        }
        secrets.remove(&caller.principal, &name).await?;
        Ok(name)
    };
    match removed.await {
        Ok(name) => done(Done::Removed, &name),
        Err(refusal) => refused(&secrets, &caller, refusal, Draft::default()).await,
    }
}

fn named(raw: String) -> Result<SecretName, Refusal> {
    SecretName::try_from(raw).map_err(|e| Refusal {
        status: StatusCode::NOT_FOUND,
        message: e.to_string(),
    })
}

/// Bindings typed one a line; blank lines are skipped.
fn parsed(text: &str) -> Result<Bindings, Refusal> {
    let mut list = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let binding: Binding = line
            .parse()
            .map_err(|e| Refusal::bad(format!("Bindings, line {}: {e}", n + 1)))?;
        list.push(binding);
    }
    Bindings::try_from(list).map_err(|e| Refusal::bad(format!("Bindings: {e}")))
}

/// Back to the page, saying what was done: a reload never sends the form again.
fn done(done: Done, name: &SecretName) -> Response {
    let done = match done {
        Done::Saved => "saved",
        Done::Replaced => "replaced",
        Done::Bound => "bound",
        Done::Removed => "removed",
    };
    Redirect::to(&format!("/secrets?done={done}&secret={name}")).into_response()
}

async fn refused(secrets: &Secrets, caller: &Caller, refusal: Refusal, draft: Draft) -> Response {
    render(
        secrets,
        caller,
        refusal.status,
        None,
        Some(refusal.message),
        draft,
    )
    .await
}

async fn render(
    secrets: &Secrets,
    caller: &Caller,
    status: StatusCode,
    notice: Option<String>,
    error: Option<String>,
    draft: Draft,
) -> Response {
    let list = match secrets.secrets(&caller.principal).await {
        Ok(list) => list,
        Err(error) => {
            let refusal = Refusal::from(error);
            return (refusal.status, refusal.message).into_response();
        }
    };
    let page = Page {
        owner: caller.principal.owner.to_string(),
        notice,
        error,
        draft,
        secrets: list.into_iter().map(Shown::from).collect(),
    };
    match page.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!(%error, "rendering the secrets page failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "rendering the page failed",
            )
                .into_response()
        }
    }
}

/// Refuses a change sent from another site: a browser says where a request comes from with
/// `Sec-Fetch-Site`, or else `Origin`, which must name the host asked. A request with neither
/// didn't come from a browser page, so no other site sent it. As Go's
/// `http.CrossOriginProtection`; no cookie or token is needed.
async fn same_origin(request: Request, next: Next) -> Response {
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let authority = request.uri().authority().map(|a| a.as_str().to_owned());
    if !safe && from_another_site(request.headers(), authority.as_deref()) {
        return (
            StatusCode::FORBIDDEN,
            "refused: the form was sent from another site",
        )
            .into_response();
    }
    next.run(request).await
}

fn from_another_site(headers: &HeaderMap, authority: Option<&str>) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return !matches!(site.as_bytes(), b"same-origin" | b"none");
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return false;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .or(authority);
    let origin_host = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, host)| host);
    !matches!((origin_host, host), (Some(o), Some(h)) if o.eq_ignore_ascii_case(h))
}

/// What every answer of the page carries: nothing outside it loads or frames it, forms post
/// only to it, and nothing is cached or sent on as a referrer.
async fn protect(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'self'; form-action 'self'; frame-ancestors 'none'; \
             base-uri 'none'",
        ),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in list {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn only_the_page_itself_or_no_browser_page_may_post() {
        let ours = [
            headers(&[("sec-fetch-site", "same-origin")]),
            headers(&[("sec-fetch-site", "none")]),
            headers(&[
                ("origin", "https://box.example.ts.net"),
                ("host", "box.example.ts.net"),
            ]),
            headers(&[("host", "box.example.ts.net")]),
        ];
        for h in &ours {
            assert!(!from_another_site(h, None), "{h:?}");
        }
        let theirs = [
            headers(&[("sec-fetch-site", "cross-site")]),
            headers(&[("sec-fetch-site", "same-site")]),
            headers(&[
                ("origin", "https://evil.example"),
                ("host", "box.example.ts.net"),
            ]),
            headers(&[("origin", "null"), ("host", "box.example.ts.net")]),
            headers(&[("origin", "https://box.example.ts.net")]),
        ];
        for h in &theirs {
            assert!(from_another_site(h, None), "{h:?}");
        }
        let h2 = headers(&[("origin", "https://box.example.ts.net")]);
        assert!(!from_another_site(&h2, Some("box.example.ts.net")));
    }

    #[test]
    fn bindings_are_typed_one_a_line() {
        let bindings = parsed("gh=GH_TOKEN\n\n  session = GITHUB_TOKEN  \n").unwrap();
        assert_eq!(typed(&bindings), "session=GITHUB_TOKEN\ngh=GH_TOKEN");
        assert!(parsed("").unwrap().is_empty());
        let refused = parsed("gh=GH_TOKEN\ngh GH_TOKEN").unwrap_err();
        assert!(
            refused.message.starts_with("Bindings, line 2:"),
            "{}",
            refused.message
        );
        assert!(parsed("gh=GH_TOKEN\ngh=GH_TOKEN").is_err());
    }
}
