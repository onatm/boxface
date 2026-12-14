//! Background processes: commands that outlive the call that started them, kept by name until
//! they end, are stopped, or the guest agent stops.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use boxface_proto::v1;
use boxface_proto::{Argv, GuestPath, ProcessName};
use tonic::Status;

use crate::process::{Group, code, cwd, env, signal_of};
use crate::status;

/// The background processes, by name.
#[derive(Debug, Default, Clone)]
pub(crate) struct Background(Arc<Mutex<BTreeMap<ProcessName, Entry>>>);

#[derive(Debug)]
struct Entry {
    info: v1::ProcessInfo,
    /// Its process group while it runs; dropped, and so killed, once it exits.
    group: Option<Group>,
}

impl Background {
    fn entries(&self) -> MutexGuard<'_, BTreeMap<ProcessName, Entry>> {
        // A panic while holding the lock leaves the map whole: every change is one insert.
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts a background process, its output going to `log`, created or truncated.
    pub(crate) fn start(
        &self,
        request: v1::StartRequest,
        home: &Path,
        credentials: &crate::credentials::Credentials,
    ) -> Result<u32, Status> {
        let name = ProcessName::try_from(request.name)?;
        let argv = Argv::try_from(request.argv)?;
        let log_path = GuestPath::try_from(request.log)?;
        let cwd = cwd(request.cwd, home)?;
        let launch = credentials.launch(argv.program(), env(request.env)?);

        let mut entries = self.entries();
        if entries.get(&name).is_some_and(|e| e.info.exited.is_none()) {
            return Err(Status::already_exists(format!("{name}: already running")));
        }
        let log =
            std::fs::File::create(log_path.as_path()).map_err(|e| status::io(&log_path, &e))?;
        let stderr = log.try_clone().map_err(|e| status::io(&log_path, &e))?;
        let mut child = tokio::process::Command::new(&launch.program)
            .arg0(argv.program())
            .args(argv.args())
            .current_dir(cwd)
            .envs(launch.env)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(stderr)
            .spawn()
            .map_err(|e| status::io(argv.program(), &e))?;
        let pid = child
            .id()
            .ok_or_else(|| Status::internal("the process ended before it started"))?;

        let info = v1::ProcessInfo {
            name: name.as_str().to_owned(),
            pid,
            argv: argv.into(),
            log: log_path.into(),
            started_ns: now_ns(),
            exited: None,
        };
        let group = Some(Group::new(pid)?);
        entries.insert(name.clone(), Entry { info, group });
        drop(entries);

        let background = self.clone();
        tokio::spawn(async move {
            let exited = child.wait().await;
            let mut entries = background.entries();
            // Only this run's entry: the name may have been started again since.
            if let Some(entry) = entries.get_mut(&name).filter(|e| e.info.pid == pid) {
                let code = exited.map_or(-1, code);
                entry.info.exited = Some(v1::Exited { code });
                // What is left of its group goes with it.
                entry.group = None;
            }
        });
        Ok(pid)
    }

    /// Every background process, by name, with its exit code once it has ended.
    pub(crate) fn list(&self) -> Vec<v1::ProcessInfo> {
        self.entries().values().map(|e| e.info.clone()).collect()
    }

    /// Signals a background process's group.
    pub(crate) fn stop(&self, request: &v1::StopRequest) -> Result<(), Status> {
        let name = ProcessName::try_from(request.name.clone())?;
        let signal = signal_of(request.signal)?;
        let entries = self.entries();
        let entry = entries
            .get(&name)
            .ok_or_else(|| Status::not_found(format!("{name}: no such process")))?;
        match (&entry.group, &entry.info.exited) {
            (Some(group), _) => {
                group.signal(signal);
                Ok(())
            }
            (None, exited) => Err(Status::failed_precondition(format!(
                "{name}: exited with code {}",
                exited.as_ref().map_or(-1, |e| e.code)
            ))),
        }
    }
}

pub(crate) fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}
