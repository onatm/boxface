//! Each environment's guest agent, where the worker says it is.

use boxface_api::{GuestConnection, GuestError, Guests};
use boxface_client::{Guest, connect};
use boxface_core::{EnvironmentId, async_trait};
use boxface_worker::WorkerClient;

use crate::config::GuestConfig;

/// Asks the worker where an environment's guest agent is, and connects to it there through
/// Firecracker's vsock socket, which the worker shares with its guest group.
pub struct WorkerGuests {
    worker: WorkerClient,
    options: connect::Options,
}

impl WorkerGuests {
    pub fn new(worker: WorkerClient, config: GuestConfig) -> Self {
        Self {
            worker,
            options: connect::Options {
                connect_timeout: config.connect_timeout,
                keepalive: config.keepalive,
            },
        }
    }
}

#[async_trait]
impl Guests for WorkerGuests {
    async fn guest(&self, environment: EnvironmentId) -> Result<Guest, GuestError> {
        let socket = self
            .worker
            .guest_socket(environment)
            .await
            .map_err(|e| GuestError(format!("where the guest is: {e}")))?;
        let channel = connect::firecracker(&socket.path, socket.port, &self.options)
            .await
            .map_err(|e| GuestError(format!("connecting to the guest: {e}")))?;
        Ok(Guest::new(channel))
    }

    async fn connection(&self, environment: EnvironmentId) -> Result<GuestConnection, GuestError> {
        let socket = self
            .worker
            .guest_socket(environment)
            .await
            .map_err(|e| GuestError(format!("where the guest is: {e}")))?;
        let connection = tokio::time::timeout(
            self.options.connect_timeout,
            connect::vsock(&socket.path, socket.port),
        )
        .await
        .map_err(|_| GuestError("connecting to the guest timed out".into()))?
        .map_err(|e| GuestError(format!("connecting to the guest: {e}")))?;
        Ok(Box::new(connection))
    }
}
