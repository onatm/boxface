//! The generated client and server talk to each other over an in-memory stream, as they will
//! over vsock: a unary call, a streamed upload, a streamed download and a status code.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use std::pin::Pin;

use boxface_proto::v1::{
    self, agent_client::AgentClient, agent_server, files_client::FilesClient, files_server,
};
use boxface_proto::{MAX_CHUNK, REVISION};
use hyper_util::rt::TokioIo;
use tokio::io::DuplexStream;
use tokio_stream::{Stream, StreamExt, iter, once};
use tonic::transport::{Channel, Endpoint, Server};
use tonic::{Code, Request, Response, Status, Streaming};

/// A guest agent whose one file lives in memory.
#[derive(Debug, Default)]
struct Guest {
    file: tokio::sync::Mutex<Vec<u8>>,
}

#[tonic::async_trait]
impl agent_server::Agent for Guest {
    async fn info(
        &self,
        _: Request<v1::InfoRequest>,
    ) -> Result<Response<v1::InfoResponse>, Status> {
        Ok(Response::new(v1::InfoResponse {
            agent: "test".into(),
            revision: REVISION,
            user: "dev".into(),
            home: "/home/dev".into(),
        }))
    }
}

type Chunks = Pin<Box<dyn Stream<Item = Result<v1::ReadResponse, Status>> + Send>>;

#[tonic::async_trait]
impl files_server::Files for Guest {
    type ReadStream = Chunks;
    type ReadTailStream = Chunks;

    async fn read(&self, request: Request<v1::ReadRequest>) -> Result<Response<Chunks>, Status> {
        if request.into_inner().path != "/file" {
            return Err(Status::not_found("no such file"));
        }
        let file = self.file.lock().await.clone();
        let opened = v1::read_response::Output::Opened(v1::Opened {
            len: file.len() as u64,
        });
        let chunks = file
            .chunks(MAX_CHUNK)
            .map(|c| v1::read_response::Output::Data(c.to_vec()))
            .collect::<Vec<_>>();
        let outputs = once(opened).chain(iter(chunks));
        Ok(Response::new(Box::pin(
            outputs.map(|o| Ok(v1::ReadResponse { output: Some(o) })),
        )))
    }

    async fn read_tail(&self, _: Request<v1::ReadTailRequest>) -> Result<Response<Chunks>, Status> {
        Err(Status::unimplemented("read_tail"))
    }

    async fn write(
        &self,
        request: Request<Streaming<v1::WriteInput>>,
    ) -> Result<Response<v1::WriteResponse>, Status> {
        let mut inputs = request.into_inner();
        let Some(v1::WriteInput {
            input: Some(v1::write_input::Input::Path(_)),
        }) = inputs.message().await?
        else {
            return Err(Status::invalid_argument("the first message is the path"));
        };
        let mut file = Vec::new();
        while let Some(input) = inputs.message().await? {
            match input.input {
                Some(v1::write_input::Input::Data(data)) => file.extend(data),
                _ => return Err(Status::invalid_argument("expected data")),
            }
        }
        let written = file.len() as u64;
        *self.file.lock().await = file;
        Ok(Response::new(v1::WriteResponse { written }))
    }

    async fn stat(
        &self,
        _: Request<v1::StatRequest>,
    ) -> Result<Response<v1::StatResponse>, Status> {
        Ok(Response::new(v1::StatResponse { stat: None }))
    }

    async fn list(
        &self,
        _: Request<v1::ListRequest>,
    ) -> Result<Response<v1::ListResponse>, Status> {
        Err(Status::unimplemented("list"))
    }

    async fn remove(
        &self,
        _: Request<v1::RemoveRequest>,
    ) -> Result<Response<v1::RemoveResponse>, Status> {
        Err(Status::unimplemented("remove"))
    }
}

/// Serves a guest agent on one end of an in-memory stream and returns a channel to the other.
async fn connect() -> Channel {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let guest = std::sync::Arc::new(Guest::default());
    tokio::spawn(
        Server::builder()
            .add_service(agent_server::AgentServer::from_arc(guest.clone()))
            .add_service(files_server::FilesServer::from_arc(guest))
            .serve_with_incoming(once(Ok::<_, std::io::Error>(server))),
    );
    let mut client = Some(client);
    Endpoint::from_static("http://guest")
        .connect_with_connector(tower::service_fn(move |_| {
            let stream = client
                .take()
                .ok_or_else(|| std::io::Error::other("connected once"));
            async move { stream.map(TokioIo::<DuplexStream>::new) }
        }))
        .await
        .unwrap()
}

#[tokio::test]
async fn info() {
    let info = AgentClient::new(connect().await)
        .info(v1::InfoRequest {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!((info.revision, info.user.as_str()), (REVISION, "dev"));
}

#[tokio::test]
async fn a_file_streams_up_and_down_in_chunks() {
    let mut files = FilesClient::new(connect().await);
    let contents: Vec<u8> = (0..MAX_CHUNK * 2 + 7).map(|i| (i % 251) as u8).collect();

    let path = once(v1::write_input::Input::Path("/file".into()));
    let data = iter(
        contents
            .chunks(MAX_CHUNK)
            .map(|c| v1::write_input::Input::Data(c.to_vec()))
            .collect::<Vec<_>>(),
    );
    let inputs = path.chain(data).map(|i| v1::WriteInput { input: Some(i) });
    let written = files.write(inputs).await.unwrap().into_inner().written;
    assert_eq!(written, contents.len() as u64);

    let request = v1::ReadRequest {
        path: "/file".into(),
        offset: 0,
        max: None,
    };
    let mut outputs = files.read(request).await.unwrap().into_inner();
    let Some(v1::read_response::Output::Opened(opened)) =
        outputs.message().await.unwrap().and_then(|r| r.output)
    else {
        panic!("the first output is opened");
    };
    assert_eq!(opened.len, contents.len() as u64);
    let mut read = Vec::new();
    while let Some(output) = outputs.message().await.unwrap() {
        let Some(v1::read_response::Output::Data(data)) = output.output else {
            panic!("expected data")
        };
        assert!(data.len() <= MAX_CHUNK);
        read.extend(data);
    }
    assert_eq!(read, contents);
}

#[tokio::test]
async fn a_failure_is_a_status_code() {
    let mut files = FilesClient::new(connect().await);
    let request = v1::ReadRequest {
        path: "/missing".into(),
        offset: 0,
        max: None,
    };
    assert_eq!(
        files.read(request).await.unwrap_err().code(),
        Code::NotFound
    );

    let not_a_path = once(v1::WriteInput {
        input: Some(v1::write_input::Input::Data(vec![1])),
    });
    assert_eq!(
        files.write(not_a_path).await.unwrap_err().code(),
        Code::InvalidArgument
    );
}
