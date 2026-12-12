//! Background processes: commands that outlive the call that started them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use boxface_proto::v1;
use boxface_proto::{Argv, GuestPath, ProcessName, Variable};

use crate::Error;

/// A background process, for [`Guest::start`](crate::Guest::start): it keeps running after
/// the call, its stdout and stderr going to `log`, until it ends, is stopped, or the VM stops.
#[derive(Clone, Debug)]
pub struct Background {
    name: ProcessName,
    argv: Argv,
    log: GuestPath,
    cwd: Option<GuestPath>,
    env: Vec<Variable>,
}

impl Background {
    /// Runs `argv` as the background process `name`, its output going to `log`, created or
    /// truncated.
    pub fn new(name: ProcessName, argv: Argv, log: GuestPath) -> Self {
        Self {
            name,
            argv,
            log,
            cwd: None,
            env: Vec::new(),
        }
    }

    /// Runs it in `cwd` instead of the guest user's home.
    pub fn cwd(mut self, cwd: GuestPath) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// Adds a variable to its environment.
    pub fn env(mut self, variable: Variable) -> Self {
        self.env.push(variable);
        self
    }

    pub(crate) fn into_request(self) -> v1::StartRequest {
        v1::StartRequest {
            name: self.name.into(),
            argv: self.argv.into(),
            cwd: self.cwd.map(Into::into),
            env: self.env.into_iter().map(Into::into).collect(),
            log: self.log.into(),
        }
    }
}

/// A background process, from [`Guest::processes`](crate::Guest::processes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    /// The name it was started as.
    pub name: ProcessName,
    /// Its process id in the guest.
    pub pid: u32,
    /// What it runs.
    pub argv: Vec<String>,
    /// The file its output goes to.
    pub log: GuestPath,
    /// When it started.
    pub started: SystemTime,
    /// Its exit code once it has ended: `128 + n` when signal `n` ended it. `None` while it
    /// runs.
    pub exited: Option<i32>,
}

impl TryFrom<v1::ProcessInfo> for ProcessInfo {
    type Error = Error;

    fn try_from(info: v1::ProcessInfo) -> Result<Self, Self::Error> {
        let invalid = |e: boxface_proto::InvalidValue| Error::protocol(e.to_string());
        Ok(Self {
            name: ProcessName::try_from(info.name).map_err(invalid)?,
            pid: info.pid,
            argv: info.argv,
            log: GuestPath::try_from(info.log).map_err(invalid)?,
            started: UNIX_EPOCH + Duration::from_nanos(info.started_ns),
            exited: info.exited.map(|e| e.code),
        })
    }
}
