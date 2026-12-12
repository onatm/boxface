//! What can go wrong in a call to the guest agent.

use std::fmt;

use tonic::Code;

/// A failed call to the guest agent.
#[derive(Debug, thiserror::Error)]
#[error("{kind}: {message}")]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

/// What kind of failure an [`Error`] is, for the host to act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A path or program that isn't there.
    NotFound,
    /// Something is already there.
    AlreadyExists,
    /// The guest user may not do this.
    PermissionDenied,
    /// A request the guest agent refused as malformed.
    InvalidArgument,
    /// The guest isn't in a state that allows it, such as removing a directory that isn't
    /// empty without `remove_all`, or writing to the image's read-only root.
    FailedPrecondition,
    /// The disk is full, or a limit was reached.
    ResourceExhausted,
    /// The guest agent doesn't have this call: its image is older than the host.
    Unimplemented,
    /// The guest can't be reached, or the connection broke.
    Unavailable,
    /// The command's call has ended, so it takes no more input.
    Ended,
    /// The guest agent answered outside the protocol.
    Protocol,
    /// Anything else the guest reported.
    Internal,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, message)
    }

    /// What kind of failure this is.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// What the guest agent or the connection said, for logs.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<tonic::Status> for Error {
    fn from(status: tonic::Status) -> Self {
        let kind = match status.code() {
            Code::NotFound => ErrorKind::NotFound,
            Code::AlreadyExists => ErrorKind::AlreadyExists,
            Code::PermissionDenied => ErrorKind::PermissionDenied,
            Code::InvalidArgument | Code::OutOfRange => ErrorKind::InvalidArgument,
            Code::FailedPrecondition => ErrorKind::FailedPrecondition,
            Code::ResourceExhausted => ErrorKind::ResourceExhausted,
            Code::Unimplemented => ErrorKind::Unimplemented,
            Code::Unavailable | Code::Cancelled | Code::DeadlineExceeded | Code::Aborted => {
                ErrorKind::Unavailable
            }
            _ => ErrorKind::Internal,
        };
        Self::new(kind, status.message())
    }
}

impl From<tonic::transport::Error> for Error {
    fn from(e: tonic::transport::Error) -> Self {
        Self::new(ErrorKind::Unavailable, e.to_string())
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "not found",
            Self::AlreadyExists => "already exists",
            Self::PermissionDenied => "permission denied",
            Self::InvalidArgument => "invalid argument",
            Self::FailedPrecondition => "failed precondition",
            Self::ResourceExhausted => "resource exhausted",
            Self::Unimplemented => "unimplemented",
            Self::Unavailable => "unavailable",
            Self::Ended => "ended",
            Self::Protocol => "protocol",
            Self::Internal => "internal",
        })
    }
}
