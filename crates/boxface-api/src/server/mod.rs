//! The routers, and the errors they answer with.

mod access;
mod access_page;
mod catalog;
mod csrf;
mod environments;
mod guests;
mod pages;
mod secrets;
mod secrets_page;
mod serve;

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use boxface_catalog::{Catalog, CatalogError, DefaultTemplate};
use boxface_core::{Error, Limits, Refusal, WorkerError};

use crate::Identity;
use crate::wire::{ApiError, Capabilities, ErrorBody, ErrorCode, LimitsView};

pub use access::{Access, Step, Way};
pub use guests::{GuestConnection, GuestError, GuestStream, Guests};
pub use serve::{Listener, ServeError, Tls, TlsError, Transport, serve};

/// Environments and their operations, over `boxface`, with `catalog` filling in what a create
/// leaves out:
///
/// - `POST /v1/environments`, `GET /v1/environments`, `GET /v1/environments/{id}`;
/// - `POST /v1/environments/{id}/start`, `POST /v1/environments/{id}/stop`,
///   `DELETE /v1/environments/{id}?disk=retain|purge`;
/// - `GET /v1/operations/{id}`, and `GET /v1/operations/{id}/events` as server-sent events.
///
/// Every route asks the request's [`ListenerIdentity`] who called.
pub fn environments(boxface: boxface_core::Boxface, catalog: Catalog) -> Router {
    guarded(environments::router(boxface, catalog))
}

/// Terminals and ports in each running environment's guest, which `guests` reaches, for a
/// caller who may use the environment:
///
/// - `GET /v1/environments/{id}/terminals`; `GET /v1/environments/{id}/terminals/{name}`, a
///   WebSocket attached to a terminal, and `DELETE` to close it;
/// - `GET /v1/environments/{id}/ports`, the ports something listens on; and
///   `GET /v1/environments/{id}/ports/{port}`, a WebSocket connected to the port;
/// - `GET /v1/environments/{id}/agent`, a WebSocket tunnel to the guest agent, for a client
///   of the guest protocol's own.
///
/// Every route asks the request's [`ListenerIdentity`] who called.
pub fn guests(boxface: boxface_core::Boxface, guests: Arc<dyn Guests>) -> Router {
    guarded(guests::router(boxface, guests))
}

/// The catalog: images and aliases, which anyone may list and only an admin may change; the
/// caller's own templates and profiles; and the host's storage.
///
/// - `GET /v1/images`; `POST /v1/images`, `GET /v1/images/staged`, `DELETE /v1/images/{id}`;
/// - `PUT /v1/image-aliases/{name}`, `DELETE /v1/image-aliases/{name}`;
/// - `GET /v1/templates`, and `GET`, `PUT` and `DELETE /v1/templates/{name}`;
/// - `GET /v1/profiles`, and `GET`, `PUT` and `DELETE /v1/profiles/{name}`;
/// - `GET /v1/storage`, for an admin, and `DELETE /v1/storage/build-cache`, the caller's own.
///
/// Every route asks the request's [`ListenerIdentity`] who called.
pub fn catalog(catalog: Catalog) -> Router {
    guarded(catalog::router(catalog))
}

/// The caller's own secrets, by variable, with who gets each. A value is sent only to make a
/// secret or replace its value, and is never returned:
///
/// - `GET /v1/secrets`, and `GET` and `DELETE /v1/secrets/{variable}`;
/// - `POST /v1/secrets`, which refuses a variable saved already (`409 secret_exists`);
/// - `PUT /v1/secrets/{variable}/value`, keeping who gets it;
/// - `PUT /v1/secrets/{variable}/scope`, keeping its value.
///
/// Every route asks the request's [`ListenerIdentity`] who called.
pub fn secrets(secrets: boxface_secrets::Secrets) -> Router {
    guarded(secrets::router(secrets))
}

/// The secrets page, for a browser: `GET /secrets` lists the caller's secrets with forms to
/// make one, replace a value, change who gets one and remove one, each a `POST` under
/// `/secrets`. It is plain HTML, with no JavaScript, and is served at the root of its
/// origin.
///
/// - A value is never shown back: not on the page, and not in a form refused.
/// - Cross-site forms are refused, as on every guarded route (CSRF protection).
/// - Every answer forbids loading anything from elsewhere, framing and caching.
///
/// Every route asks the request's [`ListenerIdentity`] who called, as the API's do.
pub fn secrets_page(secrets: boxface_secrets::Secrets) -> Router {
    guarded(secrets_page::router(secrets))
}

/// `GET /v1/access`: the ways to reach this host's API from elsewhere, as `access` says.
pub fn access(access: Arc<dyn Access>) -> Router {
    guarded(access::router(access))
}

/// `GET /v1/caller`: who the server takes the caller to be, and how they came.
pub fn caller() -> Router {
    guarded(access::caller())
}

/// The access page, for a browser: `GET /access` says how the caller came, from their
/// [`Caller`](crate::Caller)'s [`Via`](crate::Via), and the ways `access` names to reach the
/// API from elsewhere, each with where it stands and what is left to do. It changes nothing:
/// setting a way up is done on the host. Plain HTML, protected as the [`secrets_page`] is;
/// the two link to each other.
///
/// Every route asks the request's [`ListenerIdentity`] who called, as the API's do.
pub fn access_page(access: Arc<dyn Access>) -> Router {
    guarded(access_page::router(access))
}

/// The host: `GET /v1/capabilities` (the version and `limits`), which asks the request's
/// [`ListenerIdentity`] who called, and `GET /health`, which asks no one and says nothing but
/// that the server answers.
pub fn host(limits: Limits) -> Router {
    guarded(
        Router::new()
            .route("/v1/capabilities", axum::routing::get(capabilities))
            .with_state(limits),
    )
    .route("/health", axum::routing::get(|| async { "ok" }))
}

/// The identity of the listener a request came on, which [`serve`] puts in each request with
/// its [`Peer`](crate::Peer). An app that serves the routers its own way puts one in each
/// request too; a request without one is `401`.
#[derive(Clone)]
pub struct ListenerIdentity(pub Arc<dyn Identity>);

impl std::fmt::Debug for ListenerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ListenerIdentity").finish_non_exhaustive()
    }
}

/// `router` with CSRF protection and the request's identity on every route.
fn guarded(router: Router) -> Router {
    router
        .route_layer(axum::middleware::from_fn(authenticate))
        // Added last, so it runs first.
        .route_layer(axum::middleware::from_fn(csrf::csrf))
}

/// Puts the [`Caller`](crate::Caller) in the request, or answers `401`.
async fn authenticate(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let unauthorized = || {
        Failure(ApiError::new(
            ErrorCode::Unauthorized,
            "the request carries no identity this listener recognises",
        ))
        .into_response()
    };
    let Some(ListenerIdentity(identity)) = parts.extensions.get::<ListenerIdentity>().cloned()
    else {
        return unauthorized();
    };
    match identity.caller(&parts).await {
        Ok(Some(caller)) => {
            let mut request = Request::from_parts(parts, body);
            request.extensions_mut().insert(caller);
            next.run(request).await
        }
        Ok(None) => unauthorized(),
        Err(error) => {
            tracing::error!(%error, "the identity failed");
            Failure(ApiError::new(
                ErrorCode::Internal,
                "finding who called failed",
            ))
            .into_response()
        }
    }
}

async fn capabilities(State(limits): State<Limits>) -> axum::Json<Capabilities> {
    axum::Json(Capabilities {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        limits: LimitsView::from(limits),
    })
}

/// An error answered as `{"error": {...}}` with its code's status.
#[derive(Debug)]
pub(crate) struct Failure(pub(crate) ApiError);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = self.0.code.status();
        (status, axum::Json(ErrorBody { error: self.0 })).into_response()
    }
}

/// Where a catalog error came from: a name in a create's body is a bad request, and one in a
/// catalog route's path names nothing there.
#[derive(Clone, Copy)]
enum Named {
    InBody,
    InPath,
}

fn catalog_failure(error: CatalogError, named: Named) -> Failure {
    let not_found = match named {
        Named::InBody => ErrorCode::InvalidRequest,
        Named::InPath => ErrorCode::NotFound,
    };
    let code = match &error {
        CatalogError::NoSuchImage(_)
        | CatalogError::NoSuchAlias(_)
        | CatalogError::NoSuchTemplate(_)
        | CatalogError::NoSuchProfile(_) => not_found,
        CatalogError::ImageInUse { .. } => ErrorCode::ImageInUse,
        CatalogError::ProfileInUse { .. } => ErrorCode::ProfileInUse,
        CatalogError::ProfileNotReady(_) => ErrorCode::ProfileNotReady,
        CatalogError::Missing {
            default: DefaultTemplate::Unsaved,
            ..
        } => {
            return Failure(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("{error}; save one with PUT /v1/templates/default"),
            ));
        }
        CatalogError::Missing { .. } => ErrorCode::InvalidRequest,
        CatalogError::Worker(WorkerError::Unavailable(_)) => ErrorCode::WorkerUnavailable,
        CatalogError::Worker(_) => ErrorCode::WorkerFailed,
        _ => {
            tracing::error!(%error, "a catalog request failed");
            return Failure(ApiError::new(
                ErrorCode::Internal,
                "the server failed; its log says why",
            ));
        }
    };
    Failure(ApiError::new(code, error.to_string()))
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let (code, message) = match &error {
            Error::Refused(refusal) => (
                match refusal {
                    Refusal::KeyConflict => ErrorCode::IdempotencyConflict,
                    Refusal::NameTaken => ErrorCode::NameTaken,
                    Refusal::NotFound => ErrorCode::NotFound,
                    Refusal::Deleted => ErrorCode::EnvironmentDeleted,
                    Refusal::OverCapacity { .. } => ErrorCode::CapacityExceeded,
                    _ => ErrorCode::InvalidRequest,
                },
                error.to_string(),
            ),
            Error::NotFound => (ErrorCode::NotFound, error.to_string()),
            Error::NotAllowed => (ErrorCode::Forbidden, error.to_string()),
            Error::Worker(WorkerError::Unavailable(_)) => {
                (ErrorCode::WorkerUnavailable, error.to_string())
            }
            Error::Worker(_) => (ErrorCode::WorkerFailed, error.to_string()),
            // The store's and the access check's details stay in the server's log.
            _ => {
                tracing::error!(%error, "a request failed");
                (
                    ErrorCode::Internal,
                    "the server failed; its log says why".to_owned(),
                )
            }
        };
        Self(ApiError::new(code, message))
    }
}
