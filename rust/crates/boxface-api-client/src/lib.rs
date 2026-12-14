//! A typed client of Boxface's API: [`ApiClient`].
//!
//! ```no_run
//! # use boxface_api_client::*;
//! # async fn run() -> Result<(), ClientError> {
//! let client = ApiClient::builder(
//!     Endpoint::Unix("/run/boxface/api.sock".into()),
//!     std::time::Duration::from_secs(5),
//! )
//! .build()?;
//! for environment in client.environments().await? {
//!     println!("{} {:?}", environment.name, environment.observed);
//! }
//! # Ok(())
//! # }
//! ```

use std::path::PathBuf;
use std::time::Duration;

use boxface_api::wire::{
    ApiError, BindSecret, Capabilities, CreateEnvironment, EnvironmentView, ErrorBody, ErrorCode,
    IDEMPOTENCY_KEY, ImageView, ImportImage, ListeningPortView, OperationEvent, OperationView,
    PointAlias, ProfileHistory, ProfileView, SaveSecret, SecretView, StagedImageView, StepDone,
    StorageView, TemplateView, TerminalOpen, TerminalSize, TerminalView,
};
use boxface_catalog::{ImageAlias, ImportSource, ProfileName, ProfileSpec, Template, TemplateName};
use boxface_core::{DiskDisposal, EnvironmentId, IdempotencyKey, ImageId, OperationId};
use boxface_secrets::{Bindings, SecretName, SecretValue};
use reqwest::{Method, RequestBuilder, Response};
use serde::de::DeserializeOwned;

mod guests;
#[cfg(feature = "guest")]
mod tunnel;

pub use guests::{PortStream, Terminal, TerminalEvent, TerminalInput, TerminalOutput};
/// The URL type [`Endpoint::Url`] takes.
pub use reqwest::Url;

/// Where the API is.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Endpoint {
    /// A Unix socket on this host.
    Unix(PathBuf),
    /// An `http://` or `https://` URL, the API's routes under it.
    Url(Url),
}

/// Puts an [`ApiClient`] together.
#[derive(Debug)]
pub struct ApiClientBuilder {
    endpoint: Endpoint,
    connect_timeout: Duration,
    roots: Vec<reqwest::Certificate>,
}

impl ApiClientBuilder {
    /// Trusts `pem`'s certificate for TLS, besides the system's roots: for a server with a
    /// certificate of its own making.
    pub fn root_certificate(mut self, pem: &[u8]) -> Result<Self, ClientError> {
        let certificate = reqwest::Certificate::from_pem(pem).map_err(ClientError::Transport)?;
        self.roots.push(certificate);
        Ok(self)
    }

    /// The client.
    pub fn build(self) -> Result<ApiClient, ClientError> {
        let base = match &self.endpoint {
            // The host is ignored on a Unix socket; it only makes the URLs whole.
            Endpoint::Unix(_) => {
                Url::parse("http://boxface/").map_err(|e| ClientError::Decode(e.to_string()))?
            }
            Endpoint::Url(url) => url.clone(),
        };
        let http = |http1_only: Http1| {
            let mut http = reqwest::Client::builder().connect_timeout(self.connect_timeout);
            for root in &self.roots {
                http = http.add_root_certificate(root.clone());
            }
            if let Endpoint::Unix(path) = &self.endpoint {
                http = http.unix_socket(path.clone());
            }
            if let Http1::Only = http1_only {
                http = http.http1_only();
            }
            http.build().map_err(ClientError::Transport)
        };
        Ok(ApiClient {
            http: http(Http1::OrHttp2)?,
            upgrades: http(Http1::Only)?,
            base,
        })
    }
}

/// Which HTTP versions a client of the builder's speaks.
enum Http1 {
    /// HTTP/1.1 only, which a WebSocket's upgrade needs.
    Only,
    /// HTTP/2 too, when the server offers it.
    OrHttp2,
}

/// A client of Boxface's API. Cloning it shares its connections.
#[derive(Clone, Debug)]
pub struct ApiClient {
    http: reqwest::Client,
    /// For WebSockets, which upgrade an HTTP/1.1 request.
    upgrades: reqwest::Client,
    base: Url,
}

impl ApiClient {
    /// A client of the API at `endpoint`, giving up on a connection that takes longer than
    /// `connect_timeout` to open.
    pub fn builder(endpoint: Endpoint, connect_timeout: Duration) -> ApiClientBuilder {
        ApiClientBuilder {
            endpoint,
            connect_timeout,
            roots: Vec::new(),
        }
    }

    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder, ClientError> {
        let url = self
            .base
            .join(path.trim_start_matches('/'))
            .map_err(|e| ClientError::Decode(e.to_string()))?;
        Ok(self.http.request(method, url))
    }

    /// `GET /health`: whether the server answers.
    pub async fn health(&self) -> Result<(), ClientError> {
        send(self.request(Method::GET, "/health")?).await?;
        Ok(())
    }

    /// The server's version and the host's limits.
    pub async fn capabilities(&self) -> Result<Capabilities, ClientError> {
        json(self.request(Method::GET, "/v1/capabilities")?).await
    }

    /// Creates an environment; the operation that does it.
    pub async fn create(
        &self,
        environment: &CreateEnvironment,
        key: Option<&IdempotencyKey>,
    ) -> Result<OperationView, ClientError> {
        let request = self
            .request(Method::POST, "/v1/environments")?
            .json(environment);
        json(with_key(request, key)).await
    }

    /// The caller's environments that aren't deleted.
    pub async fn environments(&self) -> Result<Vec<EnvironmentView>, ClientError> {
        json(self.request(Method::GET, "/v1/environments")?).await
    }

    /// An environment the caller may see.
    pub async fn environment(&self, id: EnvironmentId) -> Result<EnvironmentView, ClientError> {
        json(self.request(Method::GET, &format!("/v1/environments/{id}"))?).await
    }

    /// Starts an environment.
    pub async fn start(
        &self,
        id: EnvironmentId,
        key: Option<&IdempotencyKey>,
    ) -> Result<OperationView, ClientError> {
        let request = self.request(Method::POST, &format!("/v1/environments/{id}/start"))?;
        json(with_key(request, key)).await
    }

    /// Stops an environment, keeping its disk.
    pub async fn stop(
        &self,
        id: EnvironmentId,
        key: Option<&IdempotencyKey>,
    ) -> Result<OperationView, ClientError> {
        let request = self.request(Method::POST, &format!("/v1/environments/{id}/stop"))?;
        json(with_key(request, key)).await
    }

    /// Deletes an environment, keeping or purging its disk.
    pub async fn delete(
        &self,
        id: EnvironmentId,
        disk: DiskDisposal,
        key: Option<&IdempotencyKey>,
    ) -> Result<OperationView, ClientError> {
        let disk = match disk {
            DiskDisposal::Retain => "retain",
            DiskDisposal::Purge => "purge",
        };
        let request = self.request(
            Method::DELETE,
            &format!("/v1/environments/{id}?disk={disk}"),
        )?;
        json(with_key(request, key)).await
    }

    /// The host's images, oldest first.
    pub async fn images(&self) -> Result<Vec<ImageView>, ClientError> {
        json(self.request(Method::GET, "/v1/images")?).await
    }

    /// The images staged in the worker's imports directory. For the host's admin.
    pub async fn staged_images(&self) -> Result<Vec<StagedImageView>, ClientError> {
        json(self.request(Method::GET, "/v1/images/staged")?).await
    }

    /// Imports the image staged at `source`. For the host's admin.
    pub async fn import_image(&self, source: &ImportSource) -> Result<Imported, ClientError> {
        let request = self
            .request(Method::POST, "/v1/images")?
            .json(&ImportImage {
                source: source.clone(),
            });
        let response = send(request).await?;
        let created = response.status() == reqwest::StatusCode::CREATED;
        let bytes = response.bytes().await.map_err(ClientError::Transport)?;
        let image =
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        Ok(if created {
            Imported::New(image)
        } else {
            Imported::Existing(image)
        })
    }

    /// Removes an image no alias points to and no environment uses. For the host's admin.
    pub async fn remove_image(&self, id: &ImageId) -> Result<(), ClientError> {
        send(self.request(Method::DELETE, &format!("/v1/images/{id}"))?).await?;
        Ok(())
    }

    /// Points `alias` to an image, made or moved. For the host's admin.
    pub async fn point_alias(
        &self,
        alias: &ImageAlias,
        image: &ImageId,
    ) -> Result<(), ClientError> {
        let request = self
            .request(Method::PUT, &format!("/v1/image-aliases/{alias}"))?
            .json(&PointAlias {
                image: image.clone(),
            });
        send(request).await?;
        Ok(())
    }

    /// Removes `alias`. For the host's admin.
    pub async fn remove_alias(&self, alias: &ImageAlias) -> Result<(), ClientError> {
        send(self.request(Method::DELETE, &format!("/v1/image-aliases/{alias}"))?).await?;
        Ok(())
    }

    /// The caller's templates, by name.
    pub async fn templates(&self) -> Result<Vec<TemplateView>, ClientError> {
        json(self.request(Method::GET, "/v1/templates")?).await
    }

    /// One of the caller's templates.
    pub async fn template(&self, name: &TemplateName) -> Result<TemplateView, ClientError> {
        json(self.request(Method::GET, &format!("/v1/templates/{name}"))?).await
    }

    /// Saves one of the caller's templates, made or replaced.
    pub async fn save_template(
        &self,
        name: &TemplateName,
        template: &Template,
    ) -> Result<TemplateView, ClientError> {
        let request = self
            .request(Method::PUT, &format!("/v1/templates/{name}"))?
            .json(template);
        json(request).await
    }

    /// Removes one of the caller's templates.
    pub async fn remove_template(&self, name: &TemplateName) -> Result<(), ClientError> {
        send(self.request(Method::DELETE, &format!("/v1/templates/{name}"))?).await?;
        Ok(())
    }

    /// The caller's profiles, by name, each with its latest revision.
    pub async fn profiles(&self) -> Result<Vec<ProfileView>, ClientError> {
        json(self.request(Method::GET, "/v1/profiles")?).await
    }

    /// One of the caller's profiles, with its revisions, newest first.
    pub async fn profile(&self, name: &ProfileName) -> Result<ProfileHistory, ClientError> {
        json(self.request(Method::GET, &format!("/v1/profiles/{name}"))?).await
    }

    /// Saves a revision of one of the caller's profiles, made if it is new. Its drive is built
    /// unless a revision built it already.
    pub async fn save_profile(
        &self,
        name: &ProfileName,
        spec: &ProfileSpec,
    ) -> Result<SavedProfile, ClientError> {
        let request = self
            .request(Method::PUT, &format!("/v1/profiles/{name}"))?
            .json(spec);
        let response = send(request).await?;
        let created = response.status() == reqwest::StatusCode::CREATED;
        let bytes = response.bytes().await.map_err(ClientError::Transport)?;
        let profile =
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        Ok(if created {
            SavedProfile::New(profile)
        } else {
            SavedProfile::Unchanged(profile)
        })
    }

    /// Removes one of the caller's profiles, which no template may name.
    pub async fn remove_profile(&self, name: &ProfileName) -> Result<(), ClientError> {
        send(self.request(Method::DELETE, &format!("/v1/profiles/{name}"))?).await?;
        Ok(())
    }

    /// How the worker's storage is used. For the host's admin.
    pub async fn storage(&self) -> Result<StorageView, ClientError> {
        json(self.request(Method::GET, "/v1/storage")?).await
    }

    /// Removes the caller's build cache, which their next build fills again.
    pub async fn remove_build_cache(&self) -> Result<(), ClientError> {
        send(self.request(Method::DELETE, "/v1/storage/build-cache")?).await?;
        Ok(())
    }

    /// The caller's secrets, by name, without their values.
    pub async fn secrets(&self) -> Result<Vec<SecretView>, ClientError> {
        json(self.request(Method::GET, "/v1/secrets")?).await
    }

    /// One of the caller's secrets, without its value.
    pub async fn secret(&self, name: &SecretName) -> Result<SecretView, ClientError> {
        json(self.request(Method::GET, &format!("/v1/secrets/{name}"))?).await
    }

    /// Saves one of the caller's secrets, made or replaced: its value and all its bindings.
    pub async fn save_secret(
        &self,
        name: &SecretName,
        value: &SecretValue,
        bindings: &Bindings,
    ) -> Result<SavedSecret, ClientError> {
        let body = SaveSecret {
            value: value.clone(),
            bindings: bindings.clone(),
        };
        let request = self
            .request(Method::PUT, &format!("/v1/secrets/{name}"))?
            .json(&body);
        let response = send(request).await?;
        let created = response.status() == reqwest::StatusCode::CREATED;
        let bytes = response.bytes().await.map_err(ClientError::Transport)?;
        let secret =
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        Ok(if created {
            SavedSecret::New(secret)
        } else {
            SavedSecret::Replaced(secret)
        })
    }

    /// Replaces the bindings of one of the caller's secrets, keeping its value.
    pub async fn bind_secret(
        &self,
        name: &SecretName,
        bindings: &Bindings,
    ) -> Result<SecretView, ClientError> {
        let body = BindSecret {
            bindings: bindings.clone(),
        };
        let request = self
            .request(Method::PUT, &format!("/v1/secrets/{name}/bindings"))?
            .json(&body);
        json(request).await
    }

    /// Removes one of the caller's secrets, with its value and bindings.
    pub async fn remove_secret(&self, name: &SecretName) -> Result<(), ClientError> {
        send(self.request(Method::DELETE, &format!("/v1/secrets/{name}"))?).await?;
        Ok(())
    }

    /// One of the caller's operations.
    pub async fn operation(&self, id: OperationId) -> Result<OperationView, ClientError> {
        json(self.request(Method::GET, &format!("/v1/operations/{id}"))?).await
    }

    /// Follows an operation: each step done, from the one after `after` (0 for all), then the
    /// operation once it ends.
    pub async fn events(&self, id: OperationId, after: usize) -> Result<Events, ClientError> {
        let mut request = self.request(Method::GET, &format!("/v1/operations/{id}/events"))?;
        if after > 0 {
            request = request.header("last-event-id", after.to_string());
        }
        Ok(Events {
            response: send(request).await?,
            buffer: Vec::new(),
            finished: false,
        })
    }

    /// `GET /v1/environments/{id}/terminals`: the terminals open in a running environment.
    pub async fn terminals(
        &self,
        environment: EnvironmentId,
    ) -> Result<Vec<TerminalView>, ClientError> {
        json(self.request(
            Method::GET,
            &format!("/v1/environments/{environment}/terminals"),
        )?)
        .await
    }

    /// Attaches to the terminal `name` in a running environment, with this client's window,
    /// opening it with `open` when it isn't open. Without `open`, a terminal that isn't open
    /// is [`ClientError::Closed`] with [`close::NOT_FOUND`](boxface_api::wire::close::NOT_FOUND).
    pub async fn attach(
        &self,
        environment: EnvironmentId,
        name: &str,
        size: TerminalSize,
        open: Option<TerminalOpen>,
    ) -> Result<Terminal, ClientError> {
        let socket = guests::upgrade(
            self.upgrade(&format!("/v1/environments/{environment}/terminals/{name}"))?,
        )
        .await?;
        Terminal::attach(socket, size, open).await
    }

    /// `DELETE /v1/environments/{id}/terminals/{name}`: kills a terminal's program; its
    /// clients see it exit.
    pub async fn close_terminal(
        &self,
        environment: EnvironmentId,
        name: &str,
    ) -> Result<(), ClientError> {
        let path = format!("/v1/environments/{environment}/terminals/{name}");
        send(self.request(Method::DELETE, &path)?).await?;
        Ok(())
    }

    /// `GET /v1/environments/{id}/ports`: the TCP ports something listens on in a running
    /// environment's guest.
    pub async fn listening(
        &self,
        environment: EnvironmentId,
    ) -> Result<Vec<ListeningPortView>, ClientError> {
        json(self.request(
            Method::GET,
            &format!("/v1/environments/{environment}/ports"),
        )?)
        .await
    }

    /// A connection to `port` on a running environment's `127.0.0.1`, which
    /// [`PortStream::relay`] relays a local connection to. `404` when nothing listens there.
    pub async fn port(
        &self,
        environment: EnvironmentId,
        port: u16,
    ) -> Result<PortStream, ClientError> {
        let path = format!("/v1/environments/{environment}/ports/{port}");
        Ok(PortStream::new(
            guests::upgrade(self.upgrade(&path)?).await?,
        ))
    }

    /// The guest agent of a running environment, through the API's tunnel
    /// (`GET /v1/environments/{id}/agent`): every call of [`boxface_client::Guest`] works on
    /// it as on a guest agent reached directly. The channel opens a tunnel now, so a refusal
    /// is the API's error, and another each time one breaks. With the `guest` feature.
    #[cfg(feature = "guest")]
    pub async fn guest(
        &self,
        environment: EnvironmentId,
        options: &boxface_client::connect::Options,
    ) -> Result<boxface_client::Guest, ClientError> {
        let path = format!("/v1/environments/{environment}/agent");
        let first = guests::upgrade(self.upgrade(&path)?).await?;
        let first = std::sync::Arc::new(std::sync::Mutex::new(Some(tunnel::Tunnel::new(first))));
        let client = self.clone();
        let channel = boxface_client::connect::through(options, move || {
            let (client, path, first) = (client.clone(), path.clone(), first.clone());
            async move {
                let opened = first.lock().ok().and_then(|mut first| first.take());
                if let Some(tunnel) = opened {
                    return Ok(tunnel);
                }
                let request = client.upgrade(&path).map_err(std::io::Error::other)?;
                let socket = guests::upgrade(request)
                    .await
                    .map_err(std::io::Error::other)?;
                Ok(tunnel::Tunnel::new(socket))
            }
        })
        .await
        .map_err(ClientError::Guest)?;
        Ok(boxface_client::Guest::new(channel))
    }

    /// A request to upgrade to a WebSocket, on the HTTP/1.1 client.
    fn upgrade(&self, path: &str) -> Result<RequestBuilder, ClientError> {
        let url = self
            .base
            .join(path.trim_start_matches('/'))
            .map_err(|e| ClientError::Decode(e.to_string()))?;
        Ok(self.upgrades.get(url))
    }

    /// Waits for an operation to end, and returns it.
    pub async fn wait(&self, id: OperationId) -> Result<OperationView, ClientError> {
        let mut events = self.events(id, 0).await?;
        while let Some(event) = events.next().await? {
            if let OperationEvent::Finished(operation) = event {
                return Ok(*operation);
            }
        }
        // The server ended the stream before the operation ended: read it as it is.
        self.operation(id).await
    }
}

fn with_key(request: RequestBuilder, key: Option<&IdempotencyKey>) -> RequestBuilder {
    match key {
        Some(key) => request.header(IDEMPOTENCY_KEY, key.as_str()),
        None => request,
    }
}

/// Sends a request; an answer that isn't a success is its [`ApiError`].
async fn send(request: RequestBuilder) -> Result<Response, ClientError> {
    let response = request.send().await.map_err(ClientError::Transport)?;
    if response.status().is_success() {
        return Ok(response);
    }
    Err(failure(response).await)
}

/// An answer that isn't what was asked for, as its [`ApiError`].
pub(crate) async fn failure(response: Response) -> ClientError {
    let status = response.status();
    let bytes = match response.bytes().await {
        Ok(bytes) => bytes,
        Err(e) => return ClientError::Transport(e),
    };
    let error = serde_json::from_slice::<ErrorBody>(&bytes)
        .map(|body| body.error)
        .unwrap_or_else(|_| ApiError {
            code: if status.is_server_error() {
                ErrorCode::Internal
            } else {
                ErrorCode::InvalidRequest
            },
            message: format!("{status}: {}", String::from_utf8_lossy(&bytes)),
            retryable: false,
        });
    ClientError::Api(error)
}

async fn json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, ClientError> {
    let bytes = send(request)
        .await?
        .bytes()
        .await
        .map_err(ClientError::Transport)?;
    serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
}

/// What [`ApiClient::import_image`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Imported {
    /// The image is new.
    New(ImageView),
    /// The host had an image with its digest already: this one.
    Existing(ImageView),
}

/// What [`ApiClient::save_profile`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedProfile {
    /// A new revision, of a new profile or not.
    New(ProfileView),
    /// The latest revision builds the same drive already: no new revision.
    Unchanged(ProfileView),
}

/// What [`ApiClient::save_secret`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedSecret {
    /// The secret is new.
    New(SecretView),
    /// The secret was there, and its value and bindings are replaced.
    Replaced(SecretView),
}

/// An operation's events, from [`ApiClient::events`].
#[derive(Debug)]
pub struct Events {
    response: Response,
    buffer: Vec<u8>,
    finished: bool,
}

impl Events {
    /// The next event, waiting for it; `None` once the operation has ended or the server
    /// closed the stream.
    pub async fn next(&mut self) -> Result<Option<OperationEvent>, ClientError> {
        loop {
            if self.finished {
                return Ok(None);
            }
            // An event ends at a blank line.
            if let Some(end) = find(&self.buffer, b"\n\n") {
                let block: Vec<u8> = self.buffer.drain(..end + 2).collect();
                if let Some(event) = self.parse(&block)? {
                    return Ok(Some(event));
                }
                continue;
            }
            match self
                .response
                .chunk()
                .await
                .map_err(ClientError::Transport)?
            {
                Some(chunk) => self.buffer.extend_from_slice(&chunk),
                None => return Ok(None),
            }
        }
    }

    fn parse(&mut self, block: &[u8]) -> Result<Option<OperationEvent>, ClientError> {
        let text = String::from_utf8_lossy(block);
        let (mut kind, mut data) = ("message", String::new());
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("event:") {
                kind = value.trim();
            } else if let Some(value) = line.strip_prefix("data:") {
                data.push_str(value.strip_prefix(' ').unwrap_or(value));
            }
        }
        let decode = |e: serde_json::Error| ClientError::Decode(e.to_string());
        match kind {
            "step" => Ok(Some(OperationEvent::Step(
                serde_json::from_str::<StepDone>(&data).map_err(decode)?,
            ))),
            "finished" => {
                self.finished = true;
                Ok(Some(OperationEvent::Finished(Box::new(
                    serde_json::from_str(&data).map_err(decode)?,
                ))))
            }
            "error" => {
                self.finished = true;
                let body: ErrorBody = serde_json::from_str(&data).map_err(decode)?;
                Err(ClientError::Api(body.error))
            }
            // Comments and events this client doesn't know.
            _ => Ok(None),
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// A request that didn't get the answer it asked for.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// The API answered with an error.
    #[error(transparent)]
    Api(ApiError),
    /// The request didn't reach the API, or its answer didn't come back.
    #[error("reaching the API: {0}")]
    Transport(reqwest::Error),
    /// A WebSocket broke, or the server closed it for a reason, with one of
    /// [`close`](boxface_api::wire::close)'s codes.
    #[error("the WebSocket closed: {code} {reason}")]
    Closed {
        /// Its close code; `1006` when it broke without one.
        code: u16,
        /// Why.
        reason: String,
    },
    /// The guest agent through the tunnel failed. With the `guest` feature.
    #[cfg(feature = "guest")]
    #[error("the guest agent: {0}")]
    Guest(boxface_client::Error),
    /// The answer wasn't what this client understands.
    #[error("reading the API's answer: {0}")]
    Decode(String),
}

impl ClientError {
    /// The API's error code, if the API answered with one.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Api(error) => Some(error.code),
            _ => None,
        }
    }
}
