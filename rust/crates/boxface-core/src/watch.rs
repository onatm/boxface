//! Following an operation as it runs.

use std::sync::Arc;

use tokio::sync::watch;

use crate::boxface::Inner;
use crate::{Error, Operation, OperationId, OwnerId, Step};

/// What happened to an operation, in the order it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// A step was done: the `number`th, counting from 1.
    Step {
        /// Its place among the operation's steps done, from 1.
        number: usize,
        /// The step.
        step: Step,
    },
    /// The operation ended, as it is now.
    Finished(Box<Operation>),
}

/// An operation followed from [`Boxface::watch`](crate::Boxface::watch): each step as it is
/// done, then the operation once it ends.
///
/// It reads the store each time the runner changes an operation, so one that joins late, or
/// falls behind, misses nothing: it gets the steps done before it started, in order.
pub struct OperationWatch {
    inner: Arc<Inner>,
    owner: OwnerId,
    id: OperationId,
    changes: watch::Receiver<u64>,
    seen: usize,
    finished: bool,
}

impl std::fmt::Debug for OperationWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperationWatch")
            .field("id", &self.id)
            .field("seen", &self.seen)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl OperationWatch {
    pub(crate) fn new(inner: Arc<Inner>, owner: OwnerId, id: OperationId) -> Self {
        let changes = inner.changes.subscribe();
        Self {
            inner,
            owner,
            id,
            changes,
            seen: 0,
            finished: false,
        }
    }

    /// Skips the first `steps` steps, as a client that saw them before reconnecting asks.
    pub fn resume_after(mut self, steps: usize) -> Self {
        self.seen = steps;
        self
    }

    /// The next thing that happens to the operation, waiting for it if need be. `None` once
    /// [`Progress::Finished`] has been given.
    pub async fn next(&mut self) -> Result<Option<Progress>, Error> {
        loop {
            if self.finished {
                return Ok(None);
            }
            // Marks what is seen now, so a change after reading the store wakes `changed`.
            self.changes.borrow_and_update();
            let operation = self
                .inner
                .store
                .operation(&self.owner, self.id)
                .await?
                .ok_or(Error::NotFound)?;
            let steps = self.inner.store.steps_done(self.id).await?;
            if let Some(&step) = steps.get(self.seen) {
                self.seen += 1;
                return Ok(Some(Progress::Step {
                    number: self.seen,
                    step,
                }));
            }
            if operation.state.is_finished() {
                self.finished = true;
                return Ok(Some(Progress::Finished(Box::new(operation))));
            }
            // The sender lives as long as `inner`, which this holds.
            if self.changes.changed().await.is_err() {
                return Ok(None);
            }
        }
    }
}
