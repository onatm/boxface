//! The routers, and the errors they answer with.

mod environments;
mod serve;

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use boxface_core::{Error, Limits, Refusal, WorkerError};

use crate::Identity;
use crate::wire::{ApiError, Capabilities, ErrorBody, ErrorCode, LimitsView};

pub use serve::{Listener, ServeError, Tls, TlsError, Transport, serve};

/// Environments and their operations, over `boxface`:
///
/// - `POST /v1/environments`, `GET /v1/environments`, `GET /v1/environments/{id}`;
/// - `POST /v1/environments/{id}/start`, `POST /v1/environments/{id}/stop`,
///   `DELETE /v1/environments/{id}?disk=retain|purge`;
/// - `GET /v1/operations/{id}`, and `GET /v1/operations/{id}/events` as server-sent events.
///
/// Every route asks the request's [`ListenerIdentity`] who called.
pub fn environments(boxface: boxface_core::Boxface) -> Router {
    guarded(environments::router(boxface))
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

/// `router` with every route asking the request's identity first.
fn guarded(router: Router) -> Router {
    router.route_layer(axum::middleware::from_fn(authenticate))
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
