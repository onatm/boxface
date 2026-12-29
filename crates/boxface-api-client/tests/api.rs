//! The API served on a Unix socket and TLS, over `Boxface` on `SqliteStore` and `FakeWorker`,
//! driven through `ApiClient`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::time::Duration;

use boxface_api::wire::{
    Attachment, BuildView, CreateEnvironment, ErrorCode, OperationEvent, StepDone, TerminalOpen,
    TerminalSize, close,
};
use boxface_api::{
    Authority, Caller, GuestConnection, GuestError, Guests, Identity, IdentityError, Listener, Tls,
    Transport, serve,
};
use boxface_api_client::{
    ApiClient, ClientError, Endpoint, Imported, SavedProfile, Terminal, TerminalEvent,
};
use boxface_catalog::{
    Added, Admin, BuildLimits, BuildReport, BuildState, BuildStep, Builder, Catalog, Home,
    ImageAlias, ImageRef, ImportSource, Packages, ProfileChoice, ProfileName, ProfileSpec, Storage,
    Template, TemplateName, Unfree,
};
use boxface_core::{
    Boxface, DesiredState, DiskDisposal, EnvironmentId, EnvironmentName, IdempotencyKey, ImageId,
    Limits, NoSharing, ObservedState, OperationState, OwnerId, Principal, Retention, Role, Step,
    async_trait,
};
use boxface_identity::Local;
use boxface_secrets::{KeyFile, Scope, SecretValue, Secrets, Variable};
use boxface_store::SqliteStore;
use boxface_testing::{FakeWorker, GuestHarness, flake_lock, image_id};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

/// A server on a Unix socket, stopped when dropped.
struct Served {
    client: ApiClient,
    worker: FakeWorker,
    builder: Builder,
    /// The secrets behind the API, for what only the secrets page does.
    secrets: Secrets,
    /// The guest agent every environment's guest is, served in a temporary directory.
    _guest: GuestHarness,
    stop: Option<oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<Result<(), boxface_api::ServeError>>,
    _dir: tempfile::TempDir,
}

impl Served {
    async fn stop(mut self) -> Result<(), boxface_api::ServeError> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        (&mut self.server).await.unwrap()
    }
}

/// One guest agent, for every environment.
struct HarnessGuests {
    guest: boxface_client::Guest,
    socket: std::path::PathBuf,
}

#[async_trait]
impl Guests for HarnessGuests {
    async fn guest(&self, _: EnvironmentId) -> Result<boxface_client::Guest, GuestError> {
        Ok(self.guest.clone())
    }

    async fn connection(&self, _: EnvironmentId) -> Result<GuestConnection, GuestError> {
        let connection = tokio::net::UnixStream::connect(&self.socket)
            .await
            .map_err(|e| GuestError(e.to_string()))?;
        Ok(Box::new(connection))
    }
}

async fn app(limits: Limits) -> (axum::Router, FakeWorker, Builder, GuestHarness, Secrets) {
    let worker = FakeWorker::new();
    let store = SqliteStore::memory().await.unwrap();
    let catalog = Catalog::new(store.clone(), worker.clone(), flake_lock());
    let builder = catalog.builder(BuildLimits {
        vcpus: 2.try_into().unwrap(),
        memory: 2048.try_into().unwrap(),
        timeout: Duration::from_secs(1800),
    });
    // One image, which `main` points to.
    let admin = Admin::new(Principal { owner: me() });
    let source = ImportSource::try_from("base").unwrap();
    worker.stage(source.clone(), image_id(1));
    let Added::New(image) = catalog.import(&admin, &source).await.unwrap() else {
        panic!("expected a new image");
    };
    catalog
        .point_alias(&admin, &main_alias(), &image.id)
        .await
        .unwrap();
    let keys = tempfile::tempdir().unwrap();
    let keeper = KeyFile::create(&keys.path().join("secrets.key")).unwrap();
    let secrets = Secrets::new(store.clone(), keeper);
    let boxface = Boxface::builder(store, worker.clone(), NoSharing)
        .limits(limits)
        .build();
    let guest = GuestHarness::start().await.unwrap();
    let guests = std::sync::Arc::new(HarnessGuests {
        guest: guest.guest().clone(),
        socket: guest.socket().to_owned(),
    });
    let app = axum::Router::new()
        .merge(boxface_api::environments(boxface.clone(), catalog.clone()))
        .merge(boxface_api::guests(boxface, guests))
        .merge(boxface_api::catalog(catalog))
        .merge(boxface_api::secrets(secrets.clone()))
        .merge(boxface_api::host(limits));
    (app, worker, builder, guest, secrets)
}

async fn serve_on_unix(identity: impl Identity + 'static, limits: Limits) -> Served {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (app, worker, builder, guest, secrets) = app(limits).await;
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve(
        app,
        vec![Listener::new(Transport::Unix(listener), identity)],
        Duration::from_secs(5),
        async {
            let _ = stopped.await;
        },
    ));
    let client = ApiClient::builder(Endpoint::Unix(socket), Duration::from_secs(5))
        .build()
        .unwrap();
    Served {
        client,
        worker,
        builder,
        secrets,
        _guest: guest,
        stop: Some(stop),
        server,
        _dir: dir,
    }
}

async fn local() -> Served {
    serve_on_unix(
        Local::new(OwnerId::try_from("me").unwrap()),
        Limits::default(),
    )
    .await
}

fn me() -> OwnerId {
    OwnerId::try_from("me").unwrap()
}

fn main_alias() -> ImageAlias {
    ImageAlias::try_from("main").unwrap()
}

fn environment(name: &str) -> CreateEnvironment {
    CreateEnvironment {
        name: EnvironmentName::try_from(name).unwrap(),
        template: None,
        image: Some(ImageRef::Alias(main_alias())),
        profile: None,
        vcpus: Some(2.try_into().unwrap()),
        memory_mib: Some(2048.try_into().unwrap()),
        disk_gib: Some(20.try_into().unwrap()),
    }
}

fn named(name: &str) -> CreateEnvironment {
    CreateEnvironment {
        name: EnvironmentName::try_from(name).unwrap(),
        template: None,
        image: None,
        profile: None,
        vcpus: None,
        memory_mib: None,
        disk_gib: None,
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ErrorCode {
    match result {
        Err(error) => error.code().unwrap_or_else(|| panic!("no code: {error}")),
        Ok(value) => panic!("expected an error, got {value:?}"),
    }
}

#[tokio::test]
async fn an_environment_is_created_stopped_started_and_deleted() {
    let served = local().await;
    let client = &served.client;

    let created = client.create(&environment("dev"), None).await.unwrap();
    let mut events = client.events(created.id, 0).await.unwrap();
    let mut steps = Vec::new();
    let finished = loop {
        match events.next().await.unwrap().expect("an event") {
            OperationEvent::Step(StepDone { number, step }) => steps.push((number, step)),
            OperationEvent::Finished(operation) => break operation,
        }
    };
    assert_eq!(finished.state, OperationState::Succeeded);
    assert_eq!(
        steps,
        [
            (1, Step::CreateDisk),
            (2, Step::CreateNetwork),
            (3, Step::StartVm),
            (4, Step::WaitReady)
        ]
    );
    assert!(events.next().await.unwrap().is_none());

    let id = created.environment;
    let env = client.environment(id).await.unwrap();
    assert_eq!(env.observed, ObservedState::Running);
    assert_eq!(env.role, Role::Manage);
    assert_eq!(env.owner.as_str(), "me");
    assert_eq!(client.environments().await.unwrap(), [env]);

    let stopped = client.stop(id, None).await.unwrap();
    assert_eq!(
        client.wait(stopped.id).await.unwrap().state,
        OperationState::Succeeded
    );
    assert!(matches!(
        client.environment(id).await.unwrap().observed,
        ObservedState::Stopped { .. }
    ));
    let started = client.start(id, None).await.unwrap();
    assert_eq!(
        client.wait(started.id).await.unwrap().state,
        OperationState::Succeeded
    );

    let deleted = client.delete(id, DiskDisposal::Purge, None).await.unwrap();
    assert_eq!(
        client.wait(deleted.id).await.unwrap().state,
        OperationState::Succeeded
    );
    let env = client.environment(id).await.unwrap();
    assert_eq!(env.desired, DesiredState::Deleted);
    assert_eq!(env.disk.retention, Retention::Purged);
    assert!(client.environments().await.unwrap().is_empty());
    assert!(served.worker.steps(id).contains(&Step::PurgeDisk));
}

#[tokio::test]
async fn a_disk_kept_from_a_deleted_environment_is_listed_until_purged() {
    let served = local().await;
    let client = &served.client;
    let id = client
        .create(&environment("dev"), None)
        .await
        .unwrap()
        .environment;
    assert!(client.retained_disks().await.unwrap().is_empty());

    for (disk, listed) in [(DiskDisposal::Retain, 1), (DiskDisposal::Purge, 0)] {
        let deleted = client.delete(id, disk, None).await.unwrap();
        client.wait(deleted.id).await.unwrap();
        let retained = client.retained_disks().await.unwrap();
        assert_eq!(retained.len(), listed);
        assert!(
            retained
                .iter()
                .all(|kept| kept.environment == id && kept.name.as_str() == "dev")
        );
    }
}

#[tokio::test]
async fn a_key_sent_again_gets_the_same_operation_and_another_request_is_refused() {
    let served = local().await;
    let client = &served.client;
    let key = IdempotencyKey::try_from("create-dev-1").unwrap();
    let request = environment("dev");
    let first = client.create(&request, Some(&key)).await.unwrap();
    let again = client.create(&request, Some(&key)).await.unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(again.idempotency_key, Some(key.clone()));
    assert_eq!(
        code(client.create(&environment("other"), Some(&key)).await),
        ErrorCode::IdempotencyConflict
    );
}

#[tokio::test]
async fn refusals_come_back_as_their_codes() {
    let limits = Limits {
        environments: Some(1),
        ..Limits::default()
    };
    let served = serve_on_unix(Local::new(OwnerId::try_from("me").unwrap()), limits).await;
    let client = &served.client;
    client.create(&environment("dev"), None).await.unwrap();
    assert_eq!(
        code(client.create(&environment("dev"), None).await),
        ErrorCode::NameTaken
    );
    assert_eq!(
        code(client.create(&environment("second"), None).await),
        ErrorCode::CapacityExceeded
    );
    assert_eq!(
        code(client.environment(EnvironmentId::new()).await),
        ErrorCode::NotFound
    );
    let capabilities = client.capabilities().await.unwrap();
    assert_eq!(capabilities.limits.environments, Some(1));
    assert_eq!(capabilities.limits.vcpus, None);
    // The refused creates count for nothing.
    let usage = client.usage().await.unwrap();
    assert_eq!((usage.environments, usage.memory_mib), (1, 2048));
    // This worker can't say what memory there is.
    assert_eq!(usage.largest_start_mib, None);
}

#[tokio::test]
async fn invalid_requests_are_refused_with_why() {
    let served = local().await;
    let created = served
        .client
        .create(&environment("dev"), None)
        .await
        .unwrap();
    // Requests this client wouldn't send, sent raw over the same socket.
    let socket = served._dir.path().join("api.sock");
    let raw = reqwest::Client::builder()
        .unix_socket(socket)
        .build()
        .unwrap();
    let send = |request: reqwest::RequestBuilder| async move {
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let body: serde_json::Value = response.json().await.unwrap();
        (
            status,
            body["error"]["code"].as_str().unwrap().to_owned(),
            body,
        )
    };

    let mut unknown = serde_json::to_value(environment("other")).unwrap();
    unknown["gpu"] = true.into();
    let (status, code, _) = send(raw.post("http://boxface/v1/environments").json(&unknown)).await;
    assert_eq!((status, code.as_str()), (400, "invalid_request"));

    let url = format!("http://boxface/v1/environments/{}", created.environment);
    let (status, code, body) = send(raw.delete(&url)).await;
    assert_eq!((status, code.as_str()), (400, "invalid_request"));
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("?disk=retain"),
        "{body}"
    );

    let (status, code, _) = send(raw.get("http://boxface/v1/environments/not-an-id")).await;
    assert_eq!((status, code.as_str()), (400, "invalid_request"));

    let (status, code, _) = send(
        raw.post("http://boxface/v1/environments")
            .header("idempotency-key", "")
            .json(&environment("third")),
    )
    .await;
    assert_eq!((status, code.as_str()), (400, "invalid_request"));
}

/// An identity that recognises no one.
struct Nobody;

#[async_trait]
impl Identity for Nobody {
    async fn caller(
        &self,
        _: &axum::http::request::Parts,
    ) -> Result<Option<Caller>, IdentityError> {
        Ok(None)
    }
}

#[tokio::test]
async fn a_request_no_identity_recognises_is_unauthorized_but_health_answers() {
    let served = serve_on_unix(Nobody, Limits::default()).await;
    assert_eq!(
        code(served.client.environments().await),
        ErrorCode::Unauthorized
    );
    assert_eq!(
        code(served.client.capabilities().await),
        ErrorCode::Unauthorized
    );
    served.client.health().await.unwrap();
}

#[tokio::test]
async fn events_resume_after_the_steps_already_seen() {
    let served = local().await;
    let client = &served.client;
    let created = client.create(&environment("dev"), None).await.unwrap();
    client.wait(created.id).await.unwrap();
    let mut events = client.events(created.id, 2).await.unwrap();
    let mut numbers = Vec::new();
    while let Some(event) = events.next().await.unwrap() {
        if let OperationEvent::Step(step) = event {
            numbers.push(step.number);
        }
    }
    assert_eq!(numbers, [3, 4]);
}

#[tokio::test]
async fn shutting_down_doesnt_wait_for_an_open_stream_of_events() {
    let served = local().await;
    served.worker.hold(Step::WaitReady);
    let created = served
        .client
        .create(&environment("dev"), None)
        .await
        .unwrap();
    let mut events = served.client.events(created.id, 0).await.unwrap();
    // The stream is open, waiting on the held step.
    for _ in 0..3 {
        events.next().await.unwrap();
    }
    let stopped = tokio::time::timeout(Duration::from_secs(5), served.stop()).await;
    stopped.expect("the server stopped").unwrap();
}

#[tokio::test]
async fn the_api_is_served_over_tls_to_a_client_that_trusts_the_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let (certificate, key) = (dir.path().join("tls.crt"), dir.path().join("tls.key"));
    std::fs::write(&certificate, generated.cert.pem()).unwrap();
    std::fs::write(&key, generated.signing_key.serialize_pem()).unwrap();
    let tls = Tls::from_files(&certificate, &key).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (app, _worker, _builder, _guest, _secrets) = app(Limits::default()).await;
    let server = tokio::spawn(serve(
        app,
        vec![Listener::new(
            Transport::Tls(listener, tls),
            Local::new(OwnerId::try_from("me").unwrap()),
        )],
        Duration::from_secs(5),
        std::future::pending(),
    ));

    let url = format!("https://localhost:{port}/").parse().unwrap();
    let client = ApiClient::builder(Endpoint::Url(url), Duration::from_secs(5))
        .root_certificate(generated.cert.pem().as_bytes())
        .unwrap()
        .build()
        .unwrap();
    client.capabilities().await.unwrap();
    let created = client.create(&environment("dev"), None).await.unwrap();
    assert_eq!(
        client.wait(created.id).await.unwrap().state,
        OperationState::Succeeded
    );

    // A client that doesn't trust the certificate doesn't get through.
    let url = format!("https://localhost:{port}/").parse().unwrap();
    let untrusting = ApiClient::builder(Endpoint::Url(url), Duration::from_secs(5))
        .build()
        .unwrap();
    assert!(matches!(
        untrusting.health().await,
        Err(ClientError::Transport(_))
    ));
    server.abort();
}

#[tokio::test]
async fn each_listener_judges_its_requests_by_its_own_identity() {
    // One server, two sockets: the host's with `Local`, the other recognising no one.
    let dir = tempfile::tempdir().unwrap();
    let (host, closed) = (dir.path().join("host.sock"), dir.path().join("closed.sock"));
    let (app, _worker, _builder, _guest, _secrets) = app(Limits::default()).await;
    let listeners = vec![
        Listener::new(
            Transport::Unix(tokio::net::UnixListener::bind(&host).unwrap()),
            Local::new(OwnerId::try_from("me").unwrap()),
        ),
        Listener::new(
            Transport::Unix(tokio::net::UnixListener::bind(&closed).unwrap()),
            Nobody,
        ),
    ];
    let server = tokio::spawn(serve(
        app,
        listeners,
        Duration::from_secs(5),
        std::future::pending(),
    ));
    let client = |socket| {
        ApiClient::builder(Endpoint::Unix(socket), Duration::from_secs(5))
            .build()
            .unwrap()
    };
    client(host).environments().await.unwrap();
    assert_eq!(
        code(client(closed).environments().await),
        ErrorCode::Unauthorized
    );
    server.abort();
}

#[tokio::test]
async fn routes_served_without_a_listener_identity_are_unauthorized() {
    use tower::ServiceExt;
    let (app, _worker, _builder, _guest, _secrets) = app(Limits::default()).await;
    let request = axum::http::Request::get("/v1/environments")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn a_create_takes_what_it_leaves_out_from_its_template_then_the_default() {
    let served = local().await;
    let client = &served.client;
    let main = client.images().await.unwrap()[0].id.clone();
    let default = TemplateName::default_template();
    client
        .save_template(
            &default,
            &Template {
                image: Some(ImageRef::Alias(main_alias())),
                vcpus: Some(2.try_into().unwrap()),
                memory_mib: Some(2048.try_into().unwrap()),
                disk_gib: Some(20.try_into().unwrap()),
                profile: None,
            },
        )
        .await
        .unwrap();
    let big = TemplateName::try_from("big").unwrap();
    client
        .save_template(
            &big,
            &Template {
                vcpus: Some(8.try_into().unwrap()),
                ..Template::default()
            },
        )
        .await
        .unwrap();
    let names: Vec<String> = client
        .templates()
        .await
        .unwrap()
        .into_iter()
        .map(|template| template.name.to_string())
        .collect();
    assert_eq!(names, ["big", "default"]);

    let body = CreateEnvironment {
        template: Some(big),
        memory_mib: Some(4096.try_into().unwrap()),
        ..named("dev")
    };
    let created = client.create(&body, None).await.unwrap();
    client.wait(created.id).await.unwrap();
    let environment = client.environment(created.environment).await.unwrap();
    assert_eq!(environment.image, main);
    assert_eq!(environment.vcpus.get(), 8); // big
    assert_eq!(environment.memory_mib.get(), 4096); // the request
    assert_eq!(environment.disk.size_gib.get(), 20); // default
}

#[tokio::test]
async fn a_create_that_leaves_fields_out_names_every_one() {
    let served = local().await;
    let error = served.client.create(&named("dev"), None).await.unwrap_err();
    let ClientError::Api(error) = error else {
        panic!("expected the API's error, got {error}");
    };
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error
            .message
            .starts_with("image, vcpus, memory_mib, disk_gib must be given"),
        "{}",
        error.message
    );
    // With no default template, the error says how to save one.
    assert!(
        error
            .message
            .ends_with("which isn't saved; save one with PUT /v1/templates/default"),
        "{}",
        error.message
    );
    let unknown = CreateEnvironment {
        template: Some(TemplateName::try_from("big").unwrap()),
        ..environment("dev")
    };
    assert_eq!(
        code(served.client.create(&unknown, None).await),
        ErrorCode::InvalidRequest
    );
}

#[tokio::test]
async fn the_admin_imports_aliases_and_removes_images() {
    let served = local().await;
    let client = &served.client;
    let images = client.images().await.unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].aliases, [main_alias()]);
    let main = images[0].id.clone();

    let source = ImportSource::try_from("next").unwrap();
    served.worker.stage(source.clone(), image_id(2));
    // `base`, imported already and left staged, and `next`.
    assert_eq!(client.staged_images().await.unwrap().len(), 2);
    let Imported::New(next) = client.import_image(&source).await.unwrap() else {
        panic!("expected a new image");
    };
    // The same files again are the same image.
    let copy = ImportSource::try_from("copy").unwrap();
    served.worker.stage(copy.clone(), image_id(2));
    assert_eq!(
        client.import_image(&copy).await.unwrap(),
        Imported::Existing(next.clone())
    );

    assert_eq!(
        code(client.remove_image(&main).await),
        ErrorCode::ImageInUse
    );
    client.point_alias(&main_alias(), &next.id).await.unwrap();
    client.remove_image(&main).await.unwrap();
    // Again, it is done already: a retry after the worker failed removes its files.
    client.remove_image(&main).await.unwrap();
    assert_eq!(
        code(client.remove_image(&image_id(99)).await),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(client.point_alias(&main_alias(), &main).await),
        ErrorCode::InvalidRequest
    );
    client.remove_alias(&main_alias()).await.unwrap();
    assert_eq!(
        code(client.remove_alias(&main_alias()).await),
        ErrorCode::NotFound
    );
    let ids: Vec<ImageId> = client
        .images()
        .await
        .unwrap()
        .into_iter()
        .map(|image| image.id)
        .collect();
    assert_eq!(ids, [next.id]);
}

/// One owner who isn't the host's admin.
struct Owner;

#[async_trait]
impl Identity for Owner {
    async fn caller(
        &self,
        _: &axum::http::request::Parts,
    ) -> Result<Option<Caller>, IdentityError> {
        Ok(Some(Caller {
            principal: Principal {
                owner: OwnerId::try_from("someone").unwrap(),
            },
            authority: Authority::Owner,
            via: boxface_api::Via::Host,
        }))
    }
}

#[tokio::test]
async fn an_owner_sees_the_images_and_keeps_templates_but_changes_no_image() {
    let served = serve_on_unix(Owner, Limits::default()).await;
    let client = &served.client;
    assert_eq!(client.images().await.unwrap().len(), 1);
    let source = ImportSource::try_from("base").unwrap();
    assert_eq!(
        code(client.import_image(&source).await),
        ErrorCode::Forbidden
    );
    assert_eq!(code(client.staged_images().await), ErrorCode::Forbidden);
    assert_eq!(
        code(client.point_alias(&main_alias(), &image_id(99)).await),
        ErrorCode::Forbidden
    );
    let default = TemplateName::default_template();
    assert_eq!(code(client.template(&default).await), ErrorCode::NotFound);
    client
        .save_template(&default, &Template::default())
        .await
        .unwrap();
    assert_eq!(client.template(&default).await.unwrap().name, default);
    client.remove_template(&default).await.unwrap();
    assert_eq!(
        code(client.remove_template(&default).await),
        ErrorCode::NotFound
    );
    assert_eq!(code(client.storage().await), ErrorCode::Forbidden);
    assert_eq!(code(client.memory().await), ErrorCode::Forbidden);
    // Their own build cache is theirs to clear.
    client.remove_build_cache().await.unwrap();
    assert_eq!(
        served.worker.caches_removed(),
        vec![OwnerId::try_from("someone").unwrap()]
    );
}

#[tokio::test]
async fn the_same_create_after_its_alias_moved_is_refused_and_says_why() {
    let served = local().await;
    let client = &served.client;
    let key = IdempotencyKey::try_from("create-dev-1").unwrap();
    let request = environment("dev");
    let first = client.create(&request, Some(&key)).await.unwrap();

    let source = ImportSource::try_from("next").unwrap();
    served.worker.stage(source.clone(), image_id(2));
    client.import_image(&source).await.unwrap();
    client
        .point_alias(&main_alias(), &image_id(2))
        .await
        .unwrap();

    let error = client.create(&request, Some(&key)).await.unwrap_err();
    let ClientError::Api(error) = error else {
        panic!("expected the API's error, got {error}");
    };
    assert_eq!(error.code, ErrorCode::IdempotencyConflict);
    assert!(
        error.message.contains("a template or alias"),
        "{}",
        error.message
    );
    // No second environment: the first is found by its name.
    let environments = client.environments().await.unwrap();
    assert_eq!(environments.len(), 1);
    assert_eq!(environments[0].id, first.environment);
}

fn ripgrep() -> ProfileSpec {
    ProfileSpec {
        home: Home::Packages(Packages::try_from(vec!["ripgrep".parse().unwrap()]).unwrap()),
        unfree: Unfree::Refused,
        dotfiles: None,
    }
}

#[tokio::test]
async fn a_profile_saved_through_the_api_is_built_and_an_environment_gets_its_drive() {
    let served = local().await;
    let client = &served.client;
    let dev = ProfileName::try_from("dev").unwrap();
    let SavedProfile::New(saved) = client.save_profile(&dev, &ripgrep()).await.unwrap() else {
        panic!("expected a new profile");
    };
    assert_eq!(saved.latest.number, 1);
    assert_eq!(saved.latest.build, BuildView::Pending { waiting: None });
    assert!(matches!(
        client.save_profile(&dev, &ripgrep()).await.unwrap(),
        SavedProfile::Unchanged(_)
    ));

    let with_profile = |profile| CreateEnvironment {
        profile: Some(profile),
        ..environment("work")
    };
    assert_eq!(
        code(
            client
                .create(&with_profile(ProfileChoice::Named(dev.clone())), None)
                .await
        ),
        ErrorCode::ProfileNotReady
    );
    assert_eq!(
        code(
            client
                .create(
                    &with_profile(ProfileChoice::Named("nope".try_into().unwrap())),
                    None
                )
                .await
        ),
        ErrorCode::InvalidRequest
    );

    let BuildStep::Started(drive) = served.builder.step().await.unwrap() else {
        panic!("nothing started");
    };
    assert_eq!(drive, saved.latest.drive);
    served.worker.finish_build(
        &drive,
        BuildState::Ready(BuildReport {
            home_path: "/nix/store/home".into(),
            closure_mib: 120,
            dotfiles_commit: None,
            log_tail: "done".into(),
        }),
    );
    served.builder.step().await.unwrap();
    let history = client.profile(&dev).await.unwrap();
    assert_eq!(history.revisions.len(), 1);
    assert!(matches!(
        history.revisions[0].build,
        BuildView::Ready {
            closure_mib: 120,
            ..
        }
    ));

    let operation = client
        .create(&with_profile(ProfileChoice::Named(dev.clone())), None)
        .await
        .unwrap();
    let environment = client.environment(operation.environment).await.unwrap();
    assert_eq!(environment.profile, Some(drive));
    assert_eq!(client.profiles().await.unwrap().len(), 1);

    // A template that names it keeps it.
    client
        .save_template(
            &TemplateName::try_from("work").unwrap(),
            &Template {
                profile: Some(ProfileChoice::Named(dev.clone())),
                ..Template::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        code(client.remove_profile(&dev).await),
        ErrorCode::ProfileInUse
    );
    client
        .remove_template(&TemplateName::try_from("work").unwrap())
        .await
        .unwrap();
    client.remove_profile(&dev).await.unwrap();
    assert_eq!(code(client.profile(&dev).await), ErrorCode::NotFound);
}

#[tokio::test]
async fn the_admin_sees_the_hosts_storage() {
    let served = local().await;
    served.worker.set_storage(Storage {
        total: 100 << 30,
        free: 60 << 30,
        images: 2 << 30,
        profile_drives: 1 << 30,
        build_caches: 3 << 30,
        data_disks: 20 << 30,
        data_disks_full: Some(40 << 30),
        largest_disk: None,
    });
    let storage = served.client.storage().await.unwrap();
    assert_eq!(storage.free, 60 << 30);
    assert_eq!(storage.build_caches, 3 << 30);
    assert_eq!(storage.data_disks_full, Some(40 << 30));
    assert_eq!(storage.largest_disk, None);
}

#[tokio::test]
async fn the_admin_sees_the_hosts_memory_and_a_create_over_it_is_refused() {
    let served = local().await;
    served.worker.set_memory(boxface_core::HostMemory {
        total: 16 << 30,
        available: 15 << 30,
        reserve: 2 << 30,
        overhead: 256 << 20,
        vms: 2,
        vms_promised: 13 << 30,
        builds_promised: 0,
    });
    let memory = served.client.memory().await.unwrap();
    assert_eq!(memory.free, 1 << 30);
    assert_eq!((memory.vms, memory.vms_promised), (2, 13 << 30));
    let usage = served.client.usage().await.unwrap();
    assert_eq!(usage.largest_start_mib, Some(768));
    assert_eq!(
        code(served.client.create(&environment("dev"), None).await),
        ErrorCode::CapacityExceeded
    );
    assert!(served.client.environments().await.unwrap().is_empty());
}

#[tokio::test]
async fn secrets_are_listed_scoped_and_removed_through_the_api_and_never_shown() {
    let served = local().await;
    let client = &served.client;
    let gh_token = Variable::try_from("GH_TOKEN").unwrap();
    let only_gh = Scope::Only("gh".parse().unwrap());
    // Values are entered on the secrets page; the client sends none.
    served
        .secrets
        .save(
            &Principal { owner: me() },
            &gh_token,
            &SecretValue::try_from("ghp_never-shown").unwrap(),
            &only_gh,
        )
        .await
        .unwrap();
    assert_eq!(client.secret(&gh_token).await.unwrap().scope, only_gh);

    let scoped = client
        .scope_secret(&gh_token, &Scope::Everywhere)
        .await
        .unwrap();
    assert_eq!(scoped.scope, Scope::Everywhere);
    let listed = client.secrets().await.unwrap();
    assert_eq!(listed, vec![scoped.clone()]);
    assert_eq!(client.secret(&gh_token).await.unwrap(), scoped);
    let shown = serde_json::to_string(&listed).unwrap();
    assert!(
        !shown.contains("ghp_never-shown") && !shown.contains("value"),
        "{shown}"
    );

    client.remove_secret(&gh_token).await.unwrap();
    assert_eq!(code(client.secret(&gh_token).await), ErrorCode::NotFound);
    assert_eq!(
        code(client.remove_secret(&gh_token).await),
        ErrorCode::NotFound
    );
    served.stop().await.unwrap();
}

/// A running environment, made through the API.
async fn running(served: &Served, name: &str) -> EnvironmentId {
    let created = served
        .client
        .create(&environment(name), None)
        .await
        .unwrap();
    served.client.wait(created.id).await.unwrap();
    created.environment
}

fn shell(script: &str) -> TerminalOpen {
    TerminalOpen {
        argv: vec!["sh".into(), "-c".into(), script.into()],
        cwd: None,
        env: [("GREETING".to_owned(), "hello".to_owned())].into(),
        scrollback: 4096,
    }
}

const WINDOW: TerminalSize = TerminalSize { rows: 24, cols: 80 };

/// Reads a terminal's output until it holds `needle`.
async fn until_output(terminal: &mut Terminal, needle: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !seen.contains(needle) {
            match terminal.next().await.unwrap() {
                Some(TerminalEvent::Output(bytes)) => {
                    seen.push_str(&String::from_utf8_lossy(&bytes))
                }
                other => panic!("expected output holding {needle:?}, got {other:?} after {seen:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} in {seen:?}"));
    seen
}

#[tokio::test]
async fn a_terminal_is_opened_shared_and_closed_through_the_api() {
    let served = local().await;
    let client = &served.client;
    let id = running(&served, "dev").await;

    let mut first = client
        .attach(id, "main", WINDOW, Some(shell("echo $GREETING; exec cat")))
        .await
        .unwrap();
    assert_eq!(first.attachment(), Attachment::Opened);
    until_output(&mut first, "hello").await;

    // Another client joins it, with what it kept, and types into it.
    let mut second = client.attach(id, "main", WINDOW, None).await.unwrap();
    assert_eq!(second.attachment(), Attachment::Joined);
    until_output(&mut second, "hello").await;
    second.stdin(b"typed\n").await.unwrap();
    until_output(&mut first, "typed").await;

    let wide = TerminalSize {
        rows: 30,
        cols: 120,
    };
    second.resize(wide).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let terminals = client.terminals(id).await.unwrap();
            if terminals[0].size == wide && terminals[0].clients == 2 {
                assert_eq!(terminals[0].name, "main");
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    client.close_terminal(id, "main").await.unwrap();
    let (_, mut output) = first.split();
    loop {
        match output.next().await.unwrap() {
            Some(TerminalEvent::Output(_)) => {}
            Some(TerminalEvent::Exited(code)) => {
                assert_eq!(code, 128 + 9);
                break;
            }
            None => panic!("ended without exited"),
        }
    }
    assert_eq!(output.next().await.unwrap(), None);
    assert!(client.terminals(id).await.unwrap().is_empty());
    assert_eq!(
        code(client.close_terminal(id, "main").await),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn attaching_to_a_terminal_that_isnt_open_closes_with_not_found() {
    let served = local().await;
    let id = running(&served, "dev").await;
    let error = served
        .client
        .attach(id, "main", WINDOW, None)
        .await
        .unwrap_err();
    let ClientError::Closed { code, reason } = error else {
        panic!("expected a close, got {error}");
    };
    assert_eq!(code, close::NOT_FOUND, "{reason}");

    let mut bad = shell("exec cat");
    bad.scrollback = 0;
    let error = served
        .client
        .attach(id, "main", WINDOW, Some(bad))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            ClientError::Closed {
                code: close::INVALID,
                ..
            }
        ),
        "{error}"
    );
}

#[tokio::test]
async fn guests_are_reached_only_in_a_running_environment_the_caller_may_use() {
    let served = local().await;
    let client = &served.client;
    assert_eq!(
        code(client.terminals(EnvironmentId::new()).await),
        ErrorCode::NotFound
    );
    let id = running(&served, "dev").await;
    let stopped = client.stop(id, None).await.unwrap();
    client.wait(stopped.id).await.unwrap();
    assert_eq!(
        code(client.terminals(id).await),
        ErrorCode::EnvironmentNotRunning
    );
    assert_eq!(
        code(client.attach(id, "main", WINDOW, None).await),
        ErrorCode::EnvironmentNotRunning
    );
    assert_eq!(
        code(client.port(id, 8080).await),
        ErrorCode::EnvironmentNotRunning
    );
}

#[tokio::test]
async fn a_port_relays_both_ways_at_once() {
    let served = local().await;
    let client = &served.client;
    let id = running(&served, "dev").await;

    // As SSH opens: the guest's side speaks first, then both sides send at once, each
    // waiting for the other's packet before the next round.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let guest = tokio::spawn(async move {
        let (connection, _) = listener.accept().await.unwrap();
        let (mut read, mut write) = connection.into_split();
        write.write_all(b"banner\r\n").await.unwrap();
        for round in 0..20u8 {
            let outgoing = vec![round; 1000];
            let send = write.write_all(&outgoing);
            let mut packet = vec![0; 1500];
            let receive = read.read_exact(&mut packet);
            let (sent, received) = tokio::join!(send, receive);
            sent.unwrap();
            received.unwrap();
            assert!(packet.iter().all(|b| *b == round));
        }
    });

    let stream = client.port(id, port).await.unwrap();
    let (local, remote) = tokio::io::duplex(64 * 1024);
    let relay = tokio::spawn(stream.relay(remote));
    let (mut read, mut write) = tokio::io::split(local);
    let mut banner = [0; 8];
    read.read_exact(&mut banner).await.unwrap();
    for round in 0..20u8 {
        let outgoing = vec![round; 1500];
        let send = write.write_all(&outgoing);
        let mut packet = vec![0; 1000];
        let receive = read.read_exact(&mut packet);
        let (sent, received) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(send, receive)
        })
        .await
        .unwrap_or_else(|_| panic!("round {round} stalled"));
        sent.unwrap();
        received.unwrap();
        assert!(packet.iter().all(|b| *b == round));
    }
    guest.await.unwrap();
    drop(write);
    drop(read);
    relay.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_port_is_relayed_through_the_api() {
    let served = local().await;
    let client = &served.client;
    let id = running(&served, "dev").await;

    // Something in the guest listens on 127.0.0.1, and answers what it reads in capitals.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.unwrap();
        let mut line = [0; 5];
        connection.read_exact(&mut line).await.unwrap();
        connection
            .write_all(&line.to_ascii_uppercase())
            .await
            .unwrap();
    });
    let listening = client.listening(id).await;
    // `listening` reads /proc, so it needs a Linux guest.
    if cfg!(target_os = "linux") {
        assert!(listening.unwrap().iter().any(|p| p.port == port));
    }

    let stream = client.port(id, port).await.unwrap();
    let (mut local, remote) = tokio::io::duplex(1024);
    let relay = tokio::spawn(stream.relay(remote));
    local.write_all(b"hello").await.unwrap();
    let mut answer = Vec::new();
    local.read_to_end(&mut answer).await.unwrap();
    assert_eq!(answer, b"HELLO");
    relay.await.unwrap().unwrap();

    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nothing = closed.local_addr().unwrap().port();
    drop(closed);
    assert_eq!(code(client.port(id, nothing).await), ErrorCode::NotFound);
}

#[cfg(feature = "guest")]
#[tokio::test]
async fn the_guest_agent_answers_every_call_through_the_tunnel() {
    use boxface_client::{Exec, connect};
    use boxface_proto::{Argv, GuestPath};

    let served = local().await;
    let options = connect::Options {
        connect_timeout: Duration::from_secs(5),
        keepalive: Duration::from_secs(30),
    };
    assert_eq!(
        code(served.client.guest(EnvironmentId::new(), &options).await),
        ErrorCode::NotFound
    );
    let id = running(&served, "dev").await;
    let guest = served.client.guest(id, &options).await.unwrap();
    assert_eq!(
        guest.info().await.unwrap().revision,
        boxface_proto::REVISION
    );

    let home = GuestPath::try_from(guest.info().await.unwrap().home).unwrap();
    let log = GuestPath::try_from(format!("{}/tunnel.log", home.as_path().display())).unwrap();
    let argv = Argv::try_from(vec![
        "sh".to_owned(),
        "-c".to_owned(),
        "echo through".to_owned(),
    ])
    .unwrap();
    let code = guest
        .exec(Exec::new(argv, log.clone(), log.clone()))
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(code, 0);
    let written = guest.read(&log, 0, None).await.unwrap().bytes;
    assert_eq!(written, b"through\n");
    guest.remove(&log).await.unwrap();

    // Calls at once share the tunnel's one connection.
    let (a, b) = tokio::join!(guest.info(), guest.terminals());
    assert!(a.is_ok() && b.unwrap().is_empty());
}
