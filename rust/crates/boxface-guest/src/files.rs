//! The `Files` service.

use std::io::SeekFrom;
use std::os::unix::fs::PermissionsExt;
use std::pin::Pin;
use std::time::UNIX_EPOCH;

use boxface_proto::v1::{self, files_server, read_response, write_input};
use boxface_proto::{GuestPath, MAX_CHUNK};
use tokio::fs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::status;

/// The mode a new file gets: readable by all, writable by the guest user.
const NEW_FILE_MODE: u32 = 0o644;

/// Files, as the user the guest agent runs as.
#[derive(Debug, Default)]
pub(crate) struct Files;

type Chunks = Pin<Box<dyn Stream<Item = Result<v1::ReadResponse, Status>> + Send>>;

#[tonic::async_trait]
impl files_server::Files for Files {
    type ReadStream = Chunks;
    type ReadTailStream = Chunks;

    async fn read(&self, request: Request<v1::ReadRequest>) -> Result<Response<Chunks>, Status> {
        let request = request.into_inner();
        let path = GuestPath::try_from(request.path)?;
        read(path, |_| request.offset, request.max).await
    }

    async fn read_tail(
        &self,
        request: Request<v1::ReadTailRequest>,
    ) -> Result<Response<Chunks>, Status> {
        let request = request.into_inner();
        let path = GuestPath::try_from(request.path)?;
        let max = request.max;
        read(path, |len| len.saturating_sub(max), Some(max)).await
    }

    async fn write(
        &self,
        request: Request<Streaming<v1::WriteInput>>,
    ) -> Result<Response<v1::WriteResponse>, Status> {
        let mut inputs = request.into_inner();
        let path = match inputs.message().await?.and_then(|i| i.input) {
            Some(write_input::Input::Path(path)) => GuestPath::try_from(path)?,
            _ => return Err(status::first("the path")),
        };
        let written = write(&path, &mut inputs).await?;
        Ok(Response::new(v1::WriteResponse { written }))
    }

    async fn stat(
        &self,
        request: Request<v1::StatRequest>,
    ) -> Result<Response<v1::StatResponse>, Status> {
        let path = GuestPath::try_from(request.into_inner().path)?;
        let stat = match fs::metadata(path.as_path()).await {
            Ok(meta) => Some(v1::FileStat {
                kind: kind(meta.file_type()).into(),
                len: meta.len(),
                modified_ns: meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(status::io(&path, &e)),
        };
        Ok(Response::new(v1::StatResponse { stat }))
    }

    async fn list(
        &self,
        request: Request<v1::ListRequest>,
    ) -> Result<Response<v1::ListResponse>, Status> {
        let path = GuestPath::try_from(request.into_inner().path)?;
        let failed = |e| status::io(&path, &e);
        let mut dir = fs::read_dir(path.as_path()).await.map_err(failed)?;
        let mut entries = Vec::new();
        while let Some(entry) = dir.next_entry().await.map_err(failed)? {
            let file_type = entry.file_type().await.map_err(failed)?;
            entries.push(v1::DirEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                kind: kind(file_type).into(),
            });
        }
        Ok(Response::new(v1::ListResponse { entries }))
    }

    async fn remove(
        &self,
        request: Request<v1::RemoveRequest>,
    ) -> Result<Response<v1::RemoveResponse>, Status> {
        let request = request.into_inner();
        let path = GuestPath::try_from(request.path)?;
        let failed = |e| status::io(&path, &e);
        let meta = fs::symlink_metadata(path.as_path()).await.map_err(failed)?;
        let removed = match (meta.is_dir(), request.recursive) {
            (true, true) => fs::remove_dir_all(path.as_path()).await,
            (true, false) => fs::remove_dir(path.as_path()).await,
            (false, _) => fs::remove_file(path.as_path()).await,
        };
        removed.map_err(failed)?;
        Ok(Response::new(v1::RemoveResponse {}))
    }
}

/// Opens a file, replies with its length, and streams from the offset `start` picks for that
/// length, up to `max` bytes.
async fn read(
    path: GuestPath,
    start: impl FnOnce(u64) -> u64,
    max: Option<u64>,
) -> Result<Response<Chunks>, Status> {
    let mut file = fs::File::open(path.as_path())
        .await
        .map_err(|e| status::io(&path, &e))?;
    let len = file
        .metadata()
        .await
        .map_err(|e| status::io(&path, &e))?
        .len();
    file.seek(SeekFrom::Start(start(len)))
        .await
        .map_err(|e| status::io(&path, &e))?;
    let reader: Pin<Box<dyn AsyncRead + Send>> = match max {
        Some(max) => Box::pin(file.take(max)),
        None => Box::pin(file),
    };

    let (tx, rx) = mpsc::channel(4);
    let opened = read_response::Output::Opened(v1::Opened { len });
    tokio::spawn(async move {
        let send = |output| v1::ReadResponse {
            output: Some(output),
        };
        if tx.send(Ok(send(opened))).await.is_err() {
            return;
        }
        let mut reader = reader;
        loop {
            let mut chunk = vec![0; MAX_CHUNK];
            let item = match reader.read(&mut chunk).await {
                Ok(0) => return,
                Ok(n) => {
                    chunk.truncate(n);
                    Ok(send(read_response::Output::Data(chunk)))
                }
                Err(e) => Err(status::io(&path, &e)),
            };
            let failed = item.is_err();
            if tx.send(item).await.is_err() || failed {
                return;
            }
        }
    });
    Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
}

/// Writes the stream's data to a temporary file beside `path` and renames it into place, so a
/// reader never sees half a file. An existing file's permissions are kept.
async fn write(path: &GuestPath, inputs: &mut Streaming<v1::WriteInput>) -> Result<u64, Status> {
    let failed = |e| status::io(path, &e);
    let parent = path
        .as_path()
        .parent()
        .ok_or_else(|| Status::invalid_argument(format!("{path}: not a file")))?;
    fs::create_dir_all(parent).await.map_err(failed)?;
    let mode = match fs::metadata(path.as_path()).await {
        Ok(meta) => meta.permissions().mode(),
        Err(_) => NEW_FILE_MODE,
    };

    let temp = tempfile::Builder::new()
        .prefix(".boxface-")
        .tempfile_in(parent)
        .map_err(failed)?;
    let (file, temp) = temp.into_parts();
    let mut file = fs::File::from_std(file);
    let mut written = 0;
    while let Some(input) = inputs.message().await? {
        match input.input {
            Some(write_input::Input::Data(data)) => {
                file.write_all(&data).await.map_err(failed)?;
                written += data.len() as u64;
            }
            _ => return Err(Status::invalid_argument("after the path, only data")),
        }
    }
    file.flush().await.map_err(failed)?;
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .await
        .map_err(failed)?;
    drop(file);
    temp.persist(path.as_path()).map_err(|e| failed(e.error))?;
    Ok(written)
}

fn kind(file_type: std::fs::FileType) -> v1::FileKind {
    if file_type.is_symlink() {
        v1::FileKind::Symlink
    } else if file_type.is_dir() {
        v1::FileKind::Dir
    } else if file_type.is_file() {
        v1::FileKind::File
    } else {
        v1::FileKind::Other
    }
}
