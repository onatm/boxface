//! The value errors every check here gives.

/// A value that isn't valid, with what it was and why.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{what} {reason}")]
pub struct InvalidValue {
    what: &'static str,
    reason: &'static str,
}

impl InvalidValue {
    /// An error for `what`, which `reason` explains.
    pub fn new(what: &'static str, reason: &'static str) -> Self {
        Self { what, reason }
    }

    /// What the value was, such as `environment name`.
    pub fn what(&self) -> &'static str {
        self.what
    }
}
