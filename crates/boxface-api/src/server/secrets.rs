//! The caller's secrets: their variables and who gets each. A value is sent only to make a
//! secret or to replace its value, and is never returned.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use boxface_secrets::{Secrets, SecretsError, Variable};

use super::Failure;
use crate::Caller;
use crate::wire::{ApiError, ErrorCode, NewSecret, NewSecretValue, ScopeSecret, SecretView};

pub(super) fn router(secrets: Secrets) -> Router {
    Router::new()
        .route("/v1/secrets", get(list).post(create))
        .route("/v1/secrets/{variable}", get(one).delete(remove))
        .route("/v1/secrets/{variable}/scope", put(scope))
        .route("/v1/secrets/{variable}/value", put(value))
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

/// Makes a secret. One of that variable is refused, so a typo never replaces another value.
async fn create(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    body: Result<Json<NewSecret>, JsonRejection>,
) -> Result<(StatusCode, Json<SecretView>), Failure> {
    let Json(body) = body.map_err(|e| invalid(e.body_text()))?;
    match secrets.secret(&caller.principal, &body.variable).await {
        Ok(_) => {
            return Err(Failure(ApiError::new(
                ErrorCode::SecretExists,
                format!(
                    "{} is saved already: replace its value instead",
                    body.variable
                ),
            )));
        }
        Err(SecretsError::NoSuchSecret(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let secret = secrets
        .save(&caller.principal, &body.variable, &body.value, &body.scope)
        .await?;
    Ok((StatusCode::CREATED, Json(secret.into())))
}

/// Replaces a secret's value, keeping who gets it.
async fn value(
    State(secrets): State<Secrets>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    body: Result<Json<NewSecretValue>, JsonRejection>,
) -> Result<Json<SecretView>, Failure> {
    let variable = in_path(raw)?;
    let Json(body) = body.map_err(|e| invalid(e.body_text()))?;
    let existing = secrets.secret(&caller.principal, &variable).await?;
    let secret = secrets
        .save(&caller.principal, &variable, &body.value, &existing.scope)
        .await?;
    Ok(Json(secret.into()))
}
