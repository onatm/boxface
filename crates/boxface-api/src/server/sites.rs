//! Refusing what another site's page sends. The identities trust how a request came: tailscaled
//! adds the login of the device a request came from, whichever page sent it. So a page on
//! another site, open in the owner's browser, could otherwise call the API as the owner.

use axum::extract::Request;
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::Failure;
use crate::wire::{ApiError, ErrorCode};

/// Refuses (`403`) a request a browser says another site's page sent, before any identity is
/// asked. A WebSocket handshake is refused the same way, since browsers don't apply CORS to
/// it. A client that isn't a browser, such as `boxfacectl`, sends neither header the check
/// reads, and passes.
pub(super) async fn this_site_only(request: Request, next: Next) -> Response {
    let authority = request.uri().authority().map(|a| a.as_str().to_owned());
    if from_another_site(request.method(), request.headers(), authority.as_deref()) {
        return Failure(ApiError::new(
            ErrorCode::Forbidden,
            "refused: the request came from another site's page",
        ))
        .into_response();
    }
    next.run(request).await
}

/// Whether a browser sent this from another site's page. A browser says where a request
/// comes from with `Sec-Fetch-Site`; one too old to, or a WebSocket handshake in some
/// browsers, has only `Origin`, which must name the host asked. Following a link here from
/// elsewhere (a `GET` navigation) is allowed: it opens a page and changes nothing. As Go's
/// `http.CrossOriginProtection`, but for every method, since a WebSocket handshake is a `GET`.
///
/// The host asked is `Host`, or `X-Forwarded-Host`, which a proxy sets: `tailscale serve`
/// sends `Host: localhost` to a Unix socket, with the host the browser asked in
/// `X-Forwarded-Host`. Another site's page can't send that header: a form or a WebSocket sets
/// no headers, and a `fetch` that sets it is preflighted, and the preflight refused here.
fn from_another_site(method: &Method, headers: &HeaderMap, authority: Option<&str>) -> bool {
    let navigation = matches!(*method, Method::GET | Method::HEAD)
        && headers
            .get("sec-fetch-mode")
            .is_some_and(|mode| mode.as_bytes() == b"navigate");
    if let Some(site) = headers.get("sec-fetch-site") {
        return !(matches!(site.as_bytes(), b"same-origin" | b"none") || navigation);
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return false;
    };
    let Some(origin) = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, host)| host)
    else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .or(authority);
    let forwarded = headers
        .get("x-forwarded-host")
        .and_then(|h| h.to_str().ok());
    ![host, forwarded]
        .into_iter()
        .flatten()
        .any(|asked| origin.eq_ignore_ascii_case(asked))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(list: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in list {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    const HOST: (&str, &str) = ("host", "box.example.ts.net");

    #[test]
    fn this_sites_pages_and_clients_that_arent_browsers_pass() {
        let ours = [
            headers(&[("sec-fetch-site", "same-origin")]),
            headers(&[("sec-fetch-site", "none")]),
            headers(&[("origin", "https://box.example.ts.net"), HOST]),
            // boxfacectl: neither header.
            headers(&[HOST]),
        ];
        for method in [Method::GET, Method::POST, Method::DELETE] {
            for h in &ours {
                assert!(!from_another_site(&method, h, None), "{method} {h:?}");
            }
        }
        let h2 = headers(&[("origin", "https://box.example.ts.net")]);
        assert!(!from_another_site(
            &Method::POST,
            &h2,
            Some("box.example.ts.net")
        ));
        // As `tailscale serve` passes it on to a Unix socket.
        let served = headers(&[
            ("origin", "https://box.example.ts.net"),
            ("host", "localhost"),
            ("x-forwarded-host", "box.example.ts.net"),
        ]);
        assert!(!from_another_site(&Method::GET, &served, None));
    }

    #[test]
    fn another_sites_requests_and_websockets_are_refused() {
        let theirs = [
            headers(&[("sec-fetch-site", "cross-site")]),
            headers(&[("sec-fetch-site", "same-site")]),
            headers(&[
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "websocket"),
            ]),
            headers(&[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "cors")]),
            // A WebSocket handshake from a browser that sends only Origin.
            headers(&[
                ("origin", "https://evil.example"),
                HOST,
                ("upgrade", "websocket"),
            ]),
            headers(&[("origin", "null"), HOST]),
            headers(&[("origin", "https://box.example.ts.net")]),
            headers(&[
                ("origin", "https://evil.example"),
                ("host", "localhost"),
                ("x-forwarded-host", "box.example.ts.net"),
            ]),
        ];
        for method in [Method::GET, Method::POST] {
            for h in &theirs {
                assert!(from_another_site(&method, h, None), "{method} {h:?}");
            }
        }
    }

    #[test]
    fn following_a_link_here_opens_a_page_but_posts_nothing() {
        let link = headers(&[
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-mode", "navigate"),
        ]);
        assert!(!from_another_site(&Method::GET, &link, None));
        assert!(from_another_site(&Method::POST, &link, None));
    }
}
