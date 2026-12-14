//! The secrets page: where the caller enters their secrets' values, in a browser, says who
//! gets each, and removes them. Plain HTML forms and no JavaScript; a value is never shown
//! back.

use askama::Template;
use axum::extract::rejection::FormRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use boxface_secrets::{Commands, Scope, Secret, SecretValue, Secrets, SecretsError, Variable};
use serde::Deserialize;

use crate::Caller;

pub(super) fn router(secrets: Secrets) -> Router {
    Router::new()
        .route("/secrets", get(page).post(create))
        .route("/secrets/page.css", get(stylesheet))
        .route("/secrets/{variable}/value", post(replace))
        .route("/secrets/{variable}/scope", post(scope))
        .route("/secrets/{variable}/remove", post(remove))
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
    variable: String,
    given: Option<Given>,
    commands: String,
}

impl Draft {
    fn everywhere(&self) -> bool {
        self.given == Some(Given::Everywhere)
    }

    fn only(&self) -> bool {
        self.given == Some(Given::Only)
    }
}

/// A saved secret, as the page shows it.
struct Shown {
    variable: String,
    updated: String,
    scope: Scope,
}

impl Shown {
    fn everywhere(&self) -> bool {
        self.scope == Scope::Everywhere
    }

    /// The commands it is given to only, as they are typed; empty when every program gets it.
    fn commands(&self) -> String {
        match &self.scope {
            Scope::Everywhere => String::new(),
            Scope::Only(commands) => commands.to_string(),
        }
    }
}

impl From<Secret> for Shown {
    fn from(secret: Secret) -> Self {
        Self {
            variable: secret.variable.to_string(),
            updated: secret.updated_at.strftime("%Y-%m-%d %H:%M UTC").to_string(),
            scope: secret.scope,
        }
    }
}

/// What was just done, said once the page is loaded again.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Done {
    Saved,
    Replaced,
    Scoped,
    Removed,
}

#[derive(Deserialize)]
struct Said {
    done: Option<Done>,
    secret: Option<String>,
}

/// Who gets a secret, as the form's choice says it; with [`Given::Only`], the commands are
/// typed beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Given {
    Everywhere,
    Only,
}

#[derive(Deserialize)]
struct NewSecret {
    variable: String,
    value: String,
    given: Option<Given>,
    commands: String,
}

#[derive(Deserialize)]
struct NewValue {
    value: String,
}

#[derive(Deserialize)]
struct NewScope {
    given: Option<Given>,
    commands: String,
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
    let notice = match (said.done, said.secret.map(Variable::try_from)) {
        (Some(done), Some(Ok(variable))) => Some(match done {
            Done::Saved => format!("Saved {variable}."),
            Done::Replaced => format!("Replaced {variable}'s value."),
            Done::Scoped => format!("Saved who gets {variable}."),
            Done::Removed => format!("Removed {variable}."),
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
        variable: form.variable.clone(),
        given: form.given,
        commands: form.commands.clone(),
    };
    match made(&secrets, &caller, form).await {
        Ok(variable) => done(Done::Saved, &variable),
        Err(refusal) => refused(&secrets, &caller, refusal, draft).await,
    }
}

async fn made(secrets: &Secrets, caller: &Caller, form: NewSecret) -> Result<Variable, Refusal> {
    let variable = Variable::try_from(form.variable).map_err(|e| Refusal::bad(e.to_string()))?;
    let value = SecretValue::try_from(form.value).map_err(|e| Refusal::bad(e.to_string()))?;
    let scope = chosen(form.given, &form.commands)?;
    match secrets.secret(&caller.principal, &variable).await {
        Ok(_) => {
            return Err(Refusal {
                status: StatusCode::CONFLICT,
                message: format!("{variable} is saved already: replace its value below."),
            });
        }
        Err(SecretsError::NoSuchSecret(_)) => {}
        Err(error) => return Err(error.into()),
    }
    secrets
        .save(&caller.principal, &variable, &value, &scope)
        .await?;
    Ok(variable)
}

/// Replaces a secret's value, keeping who gets it.
async fn replace(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    form: Result<Form<NewValue>, FormRejection>,
) -> Response {
    let replaced = async {
        let variable = named(raw)?;
        let Form(form) = form?;
        let value = SecretValue::try_from(form.value).map_err(|e| Refusal::bad(e.to_string()))?;
        let secret = secrets.secret(&caller.principal, &variable).await?;
        secrets
            .save(&caller.principal, &variable, &value, &secret.scope)
            .await?;
        Ok::<_, Refusal>(variable)
    };
    match replaced.await {
        Ok(variable) => done(Done::Replaced, &variable),
        Err(refusal) => refused(&secrets, &caller, refusal, Draft::default()).await,
    }
}

/// Replaces who gets a secret, keeping its value.
async fn scope(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    form: Result<Form<NewScope>, FormRejection>,
) -> Response {
    let scoped = async {
        let variable = named(raw)?;
        let Form(form) = form?;
        let scope = chosen(form.given, &form.commands)?;
        secrets.scope(&caller.principal, &variable, &scope).await?;
        Ok::<_, Refusal>(variable)
    };
    match scoped.await {
        Ok(variable) => done(Done::Scoped, &variable),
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
        let variable = named(raw)?;
        let Form(form) = form?;
        if form.confirm.is_none() {
            return Err(Refusal::bad(format!("Tick the box to remove {variable}.")));
        }
        secrets.remove(&caller.principal, &variable).await?;
        Ok(variable)
    };
    match removed.await {
        Ok(variable) => done(Done::Removed, &variable),
        Err(refusal) => refused(&secrets, &caller, refusal, Draft::default()).await,
    }
}

fn named(raw: String) -> Result<Variable, Refusal> {
    Variable::try_from(raw).map_err(|e| Refusal {
        status: StatusCode::NOT_FOUND,
        message: e.to_string(),
    })
}

/// The scope the form chose: every program, or only the commands typed, separated by spaces
/// or commas. The commands are read only with [`Given::Only`].
fn chosen(given: Option<Given>, commands: &str) -> Result<Scope, Refusal> {
    match given {
        None => Err(Refusal::bad(
            "Choose who gets it: every program, or only the commands named.",
        )),
        Some(Given::Everywhere) => Ok(Scope::Everywhere),
        Some(Given::Only) => commands
            .parse::<Commands>()
            .map(Scope::Only)
            .map_err(|e| Refusal::bad(format!("Only these commands: {e}"))),
    }
}

/// Back to the page, saying what was done: a reload never sends the form again.
fn done(done: Done, variable: &Variable) -> Response {
    let done = match done {
        Done::Saved => "saved",
        Done::Replaced => "replaced",
        Done::Scoped => "scoped",
        Done::Removed => "removed",
    };
    Redirect::to(&format!("/secrets?done={done}&secret={variable}")).into_response()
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
    fn the_form_chooses_every_program_or_only_the_commands_typed() {
        assert_eq!(
            chosen(Some(Given::Everywhere), "ignored").unwrap(),
            Scope::Everywhere
        );
        let only = chosen(Some(Given::Only), "gh, git").unwrap();
        assert_eq!(only.to_string(), "only gh git");
        let refused = chosen(Some(Given::Only), "  ").unwrap_err();
        assert!(
            refused.message.starts_with("Only these commands:"),
            "{}",
            refused.message
        );
        assert!(chosen(None, "gh").is_err());
    }
}
