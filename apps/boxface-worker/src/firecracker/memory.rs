//! The host's memory: a VM or a build starts only if what it may use fits beside what the
//! running ones may use, with the host's reserve left over.

use std::path::Path;

use boxface_core::{HostMemory, MemoryMib};

use super::{Firecracker, command, io};
use crate::BackendError;

const MEMINFO: &str = "/proc/meminfo";

/// What `/proc/meminfo` says, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Meminfo {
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

/// Reads `/proc/meminfo`, whose amounts are in KiB.
fn meminfo(text: &str) -> Option<Meminfo> {
    let amount = |key: &str| -> Option<u64> {
        let rest = text.lines().find_map(|line| line.strip_prefix(key))?;
        rest.split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    Some(Meminfo {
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

    /// The host's memory, and what is promised of it now.
    pub(super) async fn memory(&self) -> Result<HostMemory, BackendError> {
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
        let text = tokio::fs::read_to_string(MEMINFO)
            .await
            .map_err(|e| io(Path::new(MEMINFO), e))?;
        let host = meminfo(&text).ok_or_else(|| {
            BackendError::new(format!("{MEMINFO} has no MemTotal and MemAvailable"))
        })?;
        Ok(HostMemory {
            total: host.total,
            available: host.available,
            reserve: self.config.host_reserve_mib.saturating_mul(1 << 20),
            overhead: u64::from(self.config.memory_overhead_mib) << 20,
            vms: promised.vms,
            vms_promised: promised.vm_bytes,
            builds_promised: promised.build_bytes,
        })
    }

    /// Fails unless a VM whose guest has `guest` fits in the host's memory. The caller holds
    /// `launching` until its unit runs, so that the next one counts it.
    pub(super) async fn require_memory(&self, guest: MemoryMib) -> Result<(), BackendError> {
        self.memory()
            .await?
            .check(guest)
            .map_err(|refused| BackendError::new(refused.to_string()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn meminfo_is_read() {
        let text = "MemTotal:       16384000 kB\nMemFree:  1 kB\nMemAvailable:    8192000 kB\n";
        assert_eq!(
            meminfo(text),
            Some(Meminfo {
                total: 16_384_000 * 1024,
                available: 8_192_000 * 1024
            })
        );
        assert_eq!(meminfo("MemTotal: 1 kB\n"), None);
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
