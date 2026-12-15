//! System errors as gRPC statuses.

use std::fmt::Display;
use std::io::{self, ErrorKind};

use tonic::{Code, Status};

/// A system error about `subject` (a path, a program) as the status the protocol gives it.
pub(crate) fn io(subject: impl Display, e: &io::Error) -> Status {
    let code = match e.kind() {
        ErrorKind::NotFound => Code::NotFound,
        ErrorKind::AlreadyExists => Code::AlreadyExists,
        ErrorKind::PermissionDenied => Code::PermissionDenied,
        ErrorKind::InvalidInput | ErrorKind::InvalidFilename => Code::InvalidArgument,
        ErrorKind::DirectoryNotEmpty
        | ErrorKind::IsADirectory
        | ErrorKind::NotADirectory
        | ErrorKind::ReadOnlyFilesystem
        | ErrorKind::ResourceBusy => Code::FailedPrecondition,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded | ErrorKind::FileTooLarge => {
            Code::ResourceExhausted
        }
        _ => Code::Internal,
    };
    Status::new(code, format!("{subject}: {e}"))
}

/// A stream that didn't start with the message it must start with.
pub(crate) fn first(expected: &str) -> Status {
    Status::invalid_argument(format!("the first message must be {expected}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_errors_take_the_protocol_code() {
        for (kind, code) in [
            (ErrorKind::NotFound, Code::NotFound),
            (ErrorKind::PermissionDenied, Code::PermissionDenied),
            (ErrorKind::ReadOnlyFilesystem, Code::FailedPrecondition),
            (ErrorKind::ResourceBusy, Code::FailedPrecondition),
            (ErrorKind::StorageFull, Code::ResourceExhausted),
            (ErrorKind::Other, Code::Internal),
        ] {
            assert_eq!(io("/x", &io::Error::from(kind)).code(), code, "{kind:?}");
        }
    }
}
