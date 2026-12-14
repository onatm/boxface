//! The caller's secrets: their variables and who gets each. Values are entered on the secrets page,
//! never through the API.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use boxface_secrets::{Secrets, SecretsError, Variable};

use super::Failure;
use crate::Caller;
use crate::wire::{ApiError, ErrorCode, ScopeSecret, SecretView};

pub(super) fn router(secrets: Secrets) -> Router {
    Router::new()
        .route("/v1/secrets", get(list))
        .route("/v1/secrets/{variable}", get(one).delete(remove))
        .route("/v1/secrets/{variable}/scope", put(scope))
        .with_state(secrets)
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure(ApiError::new(ErrorCode::InvalidRequest, message))
}

fn in_path(raw: String) -> Result<Variable, Failure> {
    Variable::try_from(raw).map_err(|e| invalid(e.to_string()))
}

impl From<SecretsError> for Failure {
    fn from(error: SecretsError) -> Self {
        let code = match &error {
            SecretsError::NoSuchSecret(_) => ErrorCode::NotFound,
            // The keeper's and the store's details stay in the server's log.
            _ => {
                tracing::error!(%error, "a secrets request failed");
                return Self(ApiError::new(
                    ErrorCode::Internal,
                    "the server failed; its log says why",
                ));
            }
        };
        Self(ApiError::new(code, error.to_string()))
    }
}

async fn list(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<SecretView>>, Failure> {
    let list = secrets.secrets(&caller.principal).await?;
    Ok(Json(list.into_iter().map(SecretView::from).collect()))
}

async fn one(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<SecretView>, Failure> {
    let variable = in_path(raw)?;
    Ok(Json(
        secrets.secret(&caller.principal, &variable).await?.into(),
    ))
}

async fn scope(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    body: Result<Json<ScopeSecret>, JsonRejection>,
) -> Result<Json<SecretView>, Failure> {
    let variable = in_path(raw)?;
    let Json(body) = body.map_err(|e| invalid(e.body_text()))?;
    let secret = secrets
        .scope(&caller.principal, &variable, &body.scope)
        .await?;
    Ok(Json(secret.into()))
}

async fn remove(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let variable = in_path(raw)?;
    secrets.remove(&caller.principal, &variable).await?;
    Ok(StatusCode::NO_CONTENT)
}
