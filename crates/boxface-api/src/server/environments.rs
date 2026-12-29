//! Environments and their operations.

use std::convert::Infallible;

use axum::extract::FromRef;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use boxface_catalog::{Catalog, Choice, Template};
use boxface_core::{
    Boxface, CreateRequest, EnvironmentId, Error, IdempotencyKey, Operation, OperationId, Progress,
    Refusal, Role,
};
use futures_util::Stream;

use super::catalog::admin;
use super::{Failure, Named, catalog_failure};
use crate::Caller;
use crate::wire::{
    ApiError, CreateEnvironment, DeleteQuery, EnvironmentView, ErrorBody, ErrorCode,
    IDEMPOTENCY_KEY, MemoryView, OperationView, RetainedDiskView, StepDone, UsageView,
};

/// What the routes need: core, and the catalog for a create.
#[derive(Clone)]
struct Lifecycle {
    boxface: Boxface,
    catalog: Catalog,
}

impl FromRef<Lifecycle> for Boxface {
    fn from_ref(lifecycle: &Lifecycle) -> Self {
        lifecycle.boxface.clone()
    }
}

pub(super) fn router(boxface: Boxface, catalog: Catalog) -> Router {
    Router::new()
        .route("/v1/environments", post(create).get(list))
        .route("/v1/environments/{id}", get(environment).delete(delete))
        .route("/v1/environments/{id}/start", post(start))
        .route("/v1/environments/{id}/stop", post(stop))
        .route("/v1/operations/{id}", get(operation))
        .route("/v1/operations/{id}/events", get(events))
        .route("/v1/disks", get(disks))
        .route("/v1/usage", get(usage))
        .route("/v1/memory", get(memory))
        .with_state(Lifecycle { boxface, catalog })
}

async fn disks(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<RetainedDiskView>>, Failure> {
    let retained = boxface.retained(&caller.principal).await?;
    Ok(Json(
        retained.into_iter().map(RetainedDiskView::from).collect(),
    ))
}

async fn usage(State(boxface): State<Boxface>) -> Result<Json<UsageView>, Failure> {
    let usage = boxface.usage().await?;
    // A create asks the same, and goes on without an answer: so does this.
    let memory = boxface.memory().await.ok();
    Ok(Json(UsageView::new(usage, memory)))
}

async fn memory(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<MemoryView>, Failure> {
    admin(&caller)?;
    Ok(Json(boxface.memory().await?.into()))
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure(ApiError::new(ErrorCode::InvalidRequest, message))
}

/// The idempotency key in the headers, if any.
fn key(headers: &HeaderMap) -> Result<Option<IdempotencyKey>, Failure> {
    let Some(value) = headers.get(IDEMPOTENCY_KEY) else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .map_err(|_| invalid("the idempotency key must be text"))?;
    IdempotencyKey::try_from(value)
        .map(Some)
        .map_err(|e| invalid(format!("the idempotency key: {e}")))
}

/// `202` with the operation, and where to follow it.
fn accepted(operation: Operation) -> Response {
    let location = format!("/v1/operations/{}", operation.id);
    (
        StatusCode::ACCEPTED,
        [(header::LOCATION, location)],
        Json(OperationView::from(operation)),
    )
        .into_response()
}

fn id<T: std::str::FromStr>(raw: &str, what: &str) -> Result<T, Failure> {
    raw.parse()
        .map_err(|_| invalid(format!("{raw:?} isn't {what}")))
}

/// Fills in what the body leaves out from the catalog, then creates.
async fn create(
    State(Lifecycle { boxface, catalog }): State<Lifecycle>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    body: Result<Json<CreateEnvironment>, JsonRejection>,
) -> Result<Response, Failure> {
    let Json(body) = body.map_err(|e| invalid(e.body_text()))?;
    let idempotency_key = key(&headers)?;
    let choice = Choice {
        name: body.name,
        template: body.template,
        given: Template {
            image: body.image,
            vcpus: body.vcpus,
            memory_mib: body.memory_mib,
            disk_gib: body.disk_gib,
            profile: body.profile,
        },
    };
    let params = catalog
        .resolve(&caller.principal, choice)
        .await
        .map_err(|e| catalog_failure(e, Named::InBody))?;
    let request = CreateRequest {
        params,
        idempotency_key,
    };
    match boxface.create(&caller.principal, request).await {
        Ok(operation) => Ok(accepted(operation)),
        // Core compares what was filled in, which a template or alias changed since may make
        // differ from the first request even when the body is the same.
        Err(Error::Refused(Refusal::KeyConflict)) => Err(Failure(ApiError::new(
            ErrorCode::IdempotencyConflict,
            "the idempotency key was used before with another request, as filled in from the \
             templates and aliases then: this one differs, or a template or alias it uses \
             changed since",
        ))),
        Err(error) => Err(error.into()),
    }
}

async fn list(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Vec<EnvironmentView>>, Failure> {
    let environments = boxface.environments(&caller.principal).await?;
    Ok(Json(
        environments
            .into_iter()
            .map(|environment| EnvironmentView::new(environment, Role::Manage))
            .collect(),
    ))
}

async fn environment(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<EnvironmentView>, Failure> {
    let id: EnvironmentId = id(&raw, "an environment id")?;
    let accessible = boxface.environment(&caller.principal, id).await?;
    Ok(Json(EnvironmentView::new(
        accessible.environment,
        accessible.role,
    )))
}

async fn start(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let id = id(&raw, "an environment id")?;
    let operation = boxface.start(&caller.principal, id, key(&headers)?).await?;
    Ok(accepted(operation))
}

async fn stop(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let id = id(&raw, "an environment id")?;
    let operation = boxface.stop(&caller.principal, id, key(&headers)?).await?;
    Ok(accepted(operation))
}

async fn delete(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    query: Result<Query<DeleteQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let id = id(&raw, "an environment id")?;
    let Query(query) = query.map_err(|e| {
        invalid(format!(
            "{}; state what happens to the disk with ?disk=retain or ?disk=purge",
            e.body_text()
        ))
    })?;
    let operation = boxface
        .delete(&caller.principal, id, query.disk, key(&headers)?)
        .await?;
    Ok(accepted(operation))
}

async fn operation(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
) -> Result<Json<OperationView>, Failure> {
    let id: OperationId = id(&raw, "an operation id")?;
    Ok(Json(boxface.operation(&caller.principal, id).await?.into()))
}

/// Each step as an `event: step` whose id is its number, then `event: finished` with the
/// operation. A client that reconnects with `Last-Event-ID` gets only the steps after it.
async fn events(
    State(boxface): State<Boxface>,
    Extension(caller): Extension<Caller>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, Failure> {
    let id: OperationId = id(&raw, "an operation id")?;
    let after = match headers.get("last-event-id") {
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or_else(|| invalid("Last-Event-ID must be the number of a step"))?,
        None => 0,
    };
    let watch = boxface
        .watch(&caller.principal, id)
        .await?
        .resume_after(after);
    let stream = futures_util::stream::unfold(Some(watch), |watch| async move {
        let mut watch = watch?;
        let event = match watch.next().await {
            Ok(None) => return None,
            Ok(Some(Progress::Step { number, step })) => Event::default()
                .event("step")
                .id(number.to_string())
                .json_data(StepDone { number, step }),
            Ok(Some(Progress::Finished(operation))) => Event::default()
                .event("finished")
                .json_data(OperationView::from(*operation)),
            Err(error) => {
                let Failure(error) = Failure::from(error);
                let event = Event::default()
                    .event("error")
                    .json_data(ErrorBody { error });
                // An error ends the stream.
                return Some((Ok(event.unwrap_or_default()), None));
            }
        };
        Some((Ok(event.unwrap_or_default()), Some(watch)))
    });
    Ok(Sse::new(stream))
}
