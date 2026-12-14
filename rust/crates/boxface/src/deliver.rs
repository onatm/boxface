//! Giving each running environment its owner's secrets, through its guest agent.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use boxface_api::Guests;
use boxface_core::{Boxface, EnvironmentId, OwnerId, Principal};
use boxface_proto::{CommandName, Delivery, Variable};
use boxface_secrets::{Given, Opened, Secrets};

/// How a running environment's last delivery went, so a failure is logged once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    Delivered,
    Failed,
}

/// Why waking up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    /// Every running environment gets its owner's secrets again.
    Everyone,
    /// Only environments not given them since they started do.
    Newcomers,
}

/// Gives each running environment its owner's secrets: when it is first seen running
/// (an operation ended), to every one when secrets change, and to every one every `every`. An
/// environment whose guest agent can't be reached is tried again at each of these.
pub async fn deliver(boxface: Boxface, secrets: Secrets, guests: Arc<dyn Guests>, every: Duration) {
    let mut lifecycle = boxface.changes();
    let mut changes = secrets.changes();
    let mut ticks = crate::ticks(every);
    let mut last: HashMap<EnvironmentId, Last> = HashMap::new();
    loop {
        let wake = tokio::select! {
            _ = ticks.tick() => Wake::Everyone,
            Ok(()) = changes.changed() => Wake::Everyone,
            Ok(()) = lifecycle.changed() => Wake::Newcomers,
        };
        let running = match boxface.store().running_idle().await {
            Ok(running) => running,
            Err(error) => {
                tracing::warn!(%error, "finding running environments to deliver to failed");
                continue;
            }
        };
        last.retain(|id, _| running.iter().any(|e| e.id == *id));
        let due: Vec<_> = running
            .into_iter()
            .filter(|e| wake == Wake::Everyone || last.get(&e.id) != Some(&Last::Delivered))
            .collect();
        // Opened once per owner, and dropped when this round ends.
        let mut opened: HashMap<OwnerId, Result<Delivery, String>> = HashMap::new();
        for environment in due {
            if !opened.contains_key(&environment.owner) {
                let delivery = open(&secrets, &environment.owner).await;
                opened.insert(environment.owner.clone(), delivery);
            }
            let outcome = match &opened[&environment.owner] {
                Ok(delivery) => match guests.guest(environment.id).await {
                    Ok(guest) => guest.deliver(delivery).await.map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e.clone()),
            };
            let before = last.get(&environment.id).copied();
            match outcome {
                Ok(()) => {
                    if before != Some(Last::Delivered) {
                        tracing::info!(environment = %environment.id, "secrets delivered");
                    }
                    last.insert(environment.id, Last::Delivered);
                }
                Err(error) => {
                    if before != Some(Last::Failed) {
                        tracing::warn!(environment = %environment.id, %error, "delivering secrets failed; tried again later");
                    }
                    last.insert(environment.id, Last::Failed);
                }
            }
        }
    }
}

/// The owner's secrets, opened, as the guest protocol gives them.
async fn open(secrets: &Secrets, owner: &OwnerId) -> Result<Delivery, String> {
    let principal = Principal {
        owner: owner.clone(),
    };
    let Opened {
        everywhere,
        commands,
    } = secrets
        .opened(&principal)
        .await
        .map_err(|e| format!("opening the owner's secrets: {e}"))?;
    let mut delivery = Delivery {
        session: variables(everywhere)?,
        ..Delivery::default()
    };
    for (command, given) in commands {
        let command = CommandName::try_from(command.as_str()).map_err(|e| e.to_string())?;
        delivery.commands.insert(command, variables(given)?);
    }
    Ok(delivery)
}

fn variables(given: Vec<Given>) -> Result<Vec<Variable>, String> {
    given
        .into_iter()
        .map(|Given { variable, value }| {
            Variable::try_from((variable.as_str().to_owned(), value.expose().to_owned()))
                .map_err(|e| format!("{variable}: {e}"))
        })
        .collect()
}
