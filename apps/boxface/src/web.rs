//! The web app, embedded from `web/dist` when it was built: served to a browser at every path
//! the API doesn't route, with `index.html` for the app's own routes, such as `/secrets`.
//!
//! The files are the app's code, the same for everyone, so they are served without asking the
//! listener's identity; what the app shows comes from the API, which asks it.

use axum::body::Body;
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

/// One file of the app's build, at the path it is served at, such as `index-1a2b3c.js`.
pub struct File {
    pub path: &'static str,
    pub bytes: &'static [u8],
}

/// The app's build, or none when it wasn't built before the server was.
pub static FILES: &[File] = include!(concat!(env!("OUT_DIR"), "/web.rs"));

/// Serves `files` as the fallback of the server's routes.
pub async fn serve(files: &'static [File], method: Method, uri: Uri) -> Response {
    let path = uri.path();
    // An API route that isn't there stays a plain 404, as it was.
    if path == "/v1" || path.starts_with("/v1/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(index) = files.iter().find(|f| f.path == "index.html") else {
        return protected(
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            "no-store",
            NOT_BUILT.as_bytes(),
        );
    };
    let wanted = path.trim_start_matches('/');
    if let Some(file) = files
        .iter()
        .find(|f| f.path == wanted && f.path != "index.html")
    {
        // Every file but the index is named by its hash, so it never changes.
        return protected(
            StatusCode::OK,
            content_type(file.path),
            "public, max-age=31536000, immutable",
            file.bytes,
        );
    }
    // A file the build doesn't have, rather than one of the app's routes.
    if wanted
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains('.'))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    protected(
        StatusCode::OK,
        "text/html; charset=utf-8",
        "no-cache",
        index.bytes,
    )
}

const NOT_BUILT: &str = "This server was built without its web app. Build it with `bun ci && bun run build` \
in apps/boxface/web, then build the server again.\n";

/// An answer with what every file carries: nothing outside the server loads, frames or is
/// framed by it, and no referrer is sent on.
fn protected(
    status: StatusCode,
    content_type: &'static str,
    cache: &'static str,
    bytes: &'static [u8],
) -> Response {
    let mut response = (status, Body::from(bytes)).into_response();
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, content_type),
        (header::CACHE_CONTROL, cache),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        Some("json" | "map") => "application/json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    static BUILT: &[File] = &[
        File {
            path: "index.html",
            bytes: b"<!DOCTYPE html><script src=\"/index-abc.js\"></script>",
        },
        File {
            path: "index-abc.js",
            bytes: b"console.log(1)",
        },
    ];

    async fn get(files: &'static [File], path: &str) -> (StatusCode, String, String, String) {
        let response = serve(files, Method::GET, path.parse().unwrap()).await;
        let header = |name| {
            response
                .headers()
                .get(name)
                .map(|v: &HeaderValue| v.to_str().unwrap().to_owned())
                .unwrap_or_default()
        };
        let (kind, cache) = (header(header::CONTENT_TYPE), header(header::CACHE_CONTROL));
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (
            status,
            kind,
            cache,
            String::from_utf8(body.to_vec()).unwrap(),
        )
    }

    #[tokio::test]
    async fn the_apps_routes_get_the_index_and_its_files_are_kept() {
        for route in ["/", "/secrets", "/environments/dev"] {
            let (status, kind, cache, body) = get(BUILT, route).await;
            assert_eq!(status, StatusCode::OK, "{route}");
            assert!(
                kind.starts_with("text/html") && cache == "no-cache",
                "{route}"
            );
            assert!(body.contains("index-abc.js"));
        }
        let (status, kind, cache, body) = get(BUILT, "/index-abc.js").await;
        assert_eq!(status, StatusCode::OK);
        assert!(kind.starts_with("text/javascript") && cache.contains("immutable"));
        assert_eq!(body, "console.log(1)");
    }

    #[tokio::test]
    async fn api_routes_and_files_it_lacks_are_not_found() {
        assert_eq!(get(BUILT, "/v1/nope").await.0, StatusCode::NOT_FOUND);
        assert_eq!(get(BUILT, "/missing-1.js").await.0, StatusCode::NOT_FOUND);
        let response = serve(BUILT, Method::POST, "/secrets".parse().unwrap()).await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn a_server_built_without_it_says_how_to_build_it() {
        let (status, _, _, body) = get(&[], "/").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("bun run build"), "{body}");
    }

    /// Run where the app was built first, with `BOXFACE_WEB_BUILT` set, as CI's `web` job is.
    #[test]
    fn the_build_is_embedded_when_there_was_one() {
        if std::env::var_os("BOXFACE_WEB_BUILT").is_some() {
            let index = FILES.iter().find(|f| f.path == "index.html");
            assert!(
                index.is_some_and(|f| !f.bytes.is_empty()),
                "no index.html embedded"
            );
            assert!(FILES.iter().any(|f| f.path.ends_with(".js")));
        }
    }

    #[tokio::test]
    async fn nothing_outside_the_server_loads_or_frames_it() {
        let response = serve(BUILT, Method::GET, "/".parse().unwrap()).await;
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(policy.contains("script-src 'self'") && policy.contains("frame-ancestors 'none'"));
        assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
    }
}
