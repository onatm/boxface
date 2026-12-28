//! The host's memory: a VM or a build starts only if what it may use fits beside what the
//! running ones may use, with the host's reserve left over.

use std::fmt;
use std::path::Path;

use boxface_core::MemoryMib;

use super::{Firecracker, command, io};
use crate::BackendError;

const MEMINFO: &str = "/proc/meminfo";

/// The host's memory, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HostMemory {
    total: u64,
    available: u64,
}

/// What running units may use, whether or not they use it yet, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Promised {
    vms: u64,
    vm_bytes: u64,
    build_bytes: u64,
}

impl fmt::Display for Promised {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} MiB promised to {} running VMs and {} MiB to a profile build",
            self.vm_bytes >> 20,
            self.vms,
            self.build_bytes >> 20
        )
    }
}

/// Why a unit doesn't fit. The builder keeps a refusal's text and compares it with the last
/// one, so it says nothing that changes from moment to moment.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum Refused {
    /// What is promised already leaves too little.
    #[error(
        "not enough memory on the host for {} MiB, overhead included: it has {} MiB, with {} MiB \
         kept for the host and {promised}",
        needs >> 20, total >> 20, reserve >> 20
    )]
    Promised {
        needs: u64,
        total: u64,
        reserve: u64,
        promised: Promised,
    },
    /// The promises leave room, but something else on the host has taken it.
    #[error(
        "not enough memory on the host for {} MiB, overhead included: other programs on it use \
         more than the {} MiB kept for them",
        needs >> 20, reserve >> 20
    )]
    Unavailable { needs: u64, reserve: u64 },
}

/// Whether a unit that may use `needs` fits.
fn admit(needs: u64, reserve: u64, host: HostMemory, promised: Promised) -> Result<(), Refused> {
    let would_be = [needs, reserve, promised.vm_bytes, promised.build_bytes]
        .into_iter()
        .fold(0, u64::saturating_add);
    if would_be > host.total {
        return Err(Refused::Promised {
            needs,
            total: host.total,
            reserve,
            promised,
        });
    }
    if needs > host.available {
        return Err(Refused::Unavailable { needs, reserve });
    }
    Ok(())
}

/// Reads `/proc/meminfo`, whose amounts are in KiB.
fn host_memory(meminfo: &str) -> Option<HostMemory> {
    let amount = |key: &str| -> Option<u64> {
        let rest = meminfo.lines().find_map(|line| line.strip_prefix(key))?;
        rest.split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    Some(HostMemory {
        total: amount("MemTotal:")?,
        available: amount("MemAvailable:")?,
    })
}

/// Reads what `systemctl show` says of the VMs' and builds' units: a block of properties for
/// each, with an empty line between. A running unit without a limit is an error, since what
/// it may use isn't known.
fn promised(units: &str) -> Result<Promised, BackendError> {
    let mut promised = Promised::default();
    for block in units.split("\n\n") {
        let property = |key: &str| {
            block
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        };
        let Some(id) = property("Id") else { continue };
        if !property("ActiveState").is_some_and(command::is_running) {
            continue;
        }
        let limit = property("MemoryMax").unwrap_or_default();
        let bytes: u64 = limit.parse().map_err(|_| {
            BackendError::new(format!("{id} runs with no memory limit ({limit:?})"))
        })?;
        if id.starts_with("boxface-build-") {
            promised.build_bytes = promised.build_bytes.saturating_add(bytes);
        } else {
            promised.vms += 1;
            promised.vm_bytes = promised.vm_bytes.saturating_add(bytes);
        }
    }
    Ok(promised)
}

impl Firecracker {
    /// The most a VM's unit may use, in MiB: the guest's memory and the overhead.
    pub(super) fn unit_memory_mib(&self, guest: MemoryMib) -> u64 {
        u64::from(guest.get()) + u64::from(self.config.memory_overhead_mib)
    }

    /// Fails unless a unit that may use `mib` fits in the host's memory. The caller holds
    /// `launching` until the unit runs, so that the next one counts it.
    pub(super) async fn require_memory(&self, mib: u64) -> Result<(), BackendError> {
        let units = command::run(
            "systemctl",
            [
                "show",
                "--property=Id,ActiveState,MemoryMax",
                "boxface-vm-*.service",
                "boxface-build-*.service",
            ],
        )
        .await?;
        let promised = promised(&units)?;
        let meminfo = tokio::fs::read_to_string(MEMINFO)
            .await
            .map_err(|e| io(Path::new(MEMINFO), e))?;
        let host = host_memory(&meminfo).ok_or_else(|| {
            BackendError::new(format!("{MEMINFO} has no MemTotal and MemAvailable"))
        })?;
        let bytes = |mib: u64| mib.saturating_mul(1 << 20);
        admit(
            bytes(mib),
            bytes(self.config.host_reserve_mib),
            host,
            promised,
        )
        .map_err(|refused| BackendError::new(refused.to_string()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const GIB: u64 = 1 << 30;

    fn host(total: u64, available: u64) -> HostMemory {
        HostMemory { total, available }
    }

    #[test]
    fn a_unit_fits_up_to_the_reserve() {
        let running = Promised {
            vms: 2,
            vm_bytes: 8 * GIB,
            build_bytes: 2 * GIB,
        };
        let idle = host(16 * GIB, 15 * GIB);
        assert_eq!(admit(4 * GIB, 2 * GIB, idle, running), Ok(()));
        let refused = admit(4 * GIB + 1, 2 * GIB, idle, running).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "not enough memory on the host for 4096 MiB, overhead included: it has 16384 MiB, \
             with 2048 MiB kept for the host and 8192 MiB promised to 2 running VMs and 2048 MiB \
             to a profile build"
        );
    }

    #[test]
    fn what_others_on_the_host_took_is_not_given_out() {
        let host = host(16 * GIB, 3 * GIB);
        assert_eq!(
            admit(4 * GIB, 2 * GIB, host, Promised::default()),
            Err(Refused::Unavailable {
                needs: 4 * GIB,
                reserve: 2 * GIB
            })
        );
        assert_eq!(admit(3 * GIB, 2 * GIB, host, Promised::default()), Ok(()));
    }

    #[test]
    fn amounts_too_large_to_add_are_refused() {
        let host = host(16 * GIB, 16 * GIB);
        assert!(admit(u64::MAX, 1, host, Promised::default()).is_err());
        assert!(admit(1, u64::MAX, host, Promised::default()).is_err());
    }

    #[test]
    fn meminfo_is_read() {
        let text = "MemTotal:       16384000 kB\nMemFree:  1 kB\nMemAvailable:    8192000 kB\n";
        assert_eq!(
            host_memory(text),
            Some(host(16_384_000 * 1024, 8_192_000 * 1024))
        );
        assert_eq!(host_memory("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn running_units_count_at_their_limit() {
        let units = "\
MemoryMax=2415919104
Id=boxface-vm-a.service
ActiveState=active

MemoryMax=1342177280
Id=boxface-vm-b.service
ActiveState=deactivating

MemoryMax=infinity
Id=boxface-vm-c.service
ActiveState=inactive

Id=boxface-build-d.service
ActiveState=active
MemoryMax=2415919104

Id=boxface-build-e.service
ActiveState=failed
MemoryMax=2415919104
";
        assert_eq!(
            promised(units).unwrap(),
            Promised {
                vms: 2,
                vm_bytes: 2_415_919_104 + 1_342_177_280,
                build_bytes: 2_415_919_104,
            }
        );
        assert_eq!(promised("").unwrap(), Promised::default());
        assert_eq!(promised("\n").unwrap(), Promised::default());
    }

    #[test]
    fn a_running_unit_without_a_limit_is_an_error() {
        let units = "Id=boxface-vm-a.service\nActiveState=active\nMemoryMax=infinity\n";
        assert!(promised(units).is_err());
    }
}
