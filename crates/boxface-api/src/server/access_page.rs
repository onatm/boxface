//! The access page: how the caller came, and the ways to reach this host's API from
//! elsewhere, each with what is left to do, as the app says.

use std::sync::Arc;

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};

use super::access::{Access, Way};
use super::pages;
use crate::{Caller, Via};

pub(super) fn router(access: Arc<dyn Access>) -> Router {
    Router::new()
        .route("/access", get(page))
        .route("/access/page.css", get(pages::stylesheet))
        .with_state(access)
        .layer(middleware::from_fn(pages::protect))
}

/// The page, as it is rendered.
#[derive(Template)]
#[template(path = "access.html")]
struct Page {
    owner: String,
    connected: String,
    ways: Vec<Way>,
}

async fn page(
    State(access): State<Arc<dyn Access>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let page = Page {
        owner: caller.principal.owner.to_string(),
        connected: connected(&caller.via),
        ways: access.ways(&caller).await,
    };
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!(%error, "rendering the access page failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "rendering the page failed",
            )
                .into_response()
        }
    }
}

/// How the caller came, as the page says it.
fn connected(via: &Via) -> String {
    match via {
        Via::Host => {
            "You're connected from this host: through its socket, or a tunnel to it.".into()
        }
        Via::Network { network, login } => {
            format!("You're connected over {network}, as {login}.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_says_how_the_caller_came() {
        assert_eq!(
            connected(&Via::Network {
                network: "Tailscale".into(),
                login: "alice@github".into(),
            }),
            "You're connected over Tailscale, as alice@github."
        );
        assert!(connected(&Via::Host).starts_with("You're connected from this host"));
    }
}
