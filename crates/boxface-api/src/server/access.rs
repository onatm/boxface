//! The ways to reach this host's API from elsewhere, as the app says them, and who the caller
//! is: `GET /v1/access` and `GET /v1/caller`.

use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::routing::get;
use axum::{Extension, Json, Router};

use crate::Caller;
use crate::wire::{AccessView, CallerView, StepView, ViaView, WayView};

/// The ways to reach this host's API from elsewhere, which the host page shows. The app
/// says them, from what it knows of its listeners and of the networks they are reached
/// through; the page changes nothing.
#[async_trait]
pub trait Access: Send + Sync {
    /// The ways in, as they are now, for `caller`.
    async fn ways(&self, caller: &Caller) -> Vec<Way>;
}

/// One way to reach the API, such as a tailnet or an SSH tunnel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    /// Its name, such as `Tailscale`.
    pub name: String,
    /// Where it stands, in a sentence.
    pub state: String,
    /// Where the API is reached this way, once it is.
    pub url: Option<String>,
    /// What to do next, in order: to set it up, or to use it.
    pub steps: Vec<Step>,
}

/// One thing to do, with the command that does it, if there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// What to do.
    pub text: String,
    /// The command to run, as it is typed, but for what only its reader knows: `<user>`.
    pub command: Option<String>,
}

pub(super) fn router(access: Arc<dyn Access>) -> Router {
    Router::new()
        .route("/v1/access", get(ways))
        .with_state(access)
}

pub(super) fn caller() -> Router {
    Router::new().route("/v1/caller", get(who))
}

async fn ways(
    State(access): State<Arc<dyn Access>>,
    Extension(caller): Extension<Caller>,
) -> Json<AccessView> {
    let ways = access.ways(&caller).await;
    Json(AccessView {
        ways: ways
            .into_iter()
            .map(|way| WayView {
                name: way.name,
                state: way.state,
                url: way.url,
                steps: way
                    .steps
                    .into_iter()
                    .map(|step| StepView {
                        text: step.text,
                        command: step.command,
                    })
                    .collect(),
            })
            .collect(),
    })
}

async fn who(Extension(caller): Extension<Caller>) -> Json<CallerView> {
    Json(CallerView {
        owner: caller.principal.owner.clone(),
        authority: caller.authority,
        via: ViaView::from(&caller.via),
    })
}
