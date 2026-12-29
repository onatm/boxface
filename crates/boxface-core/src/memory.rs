//! The host's memory, and whether a VM fits in it.

use crate::MemoryMib;

/// The host's memory, in bytes: what it has, and what is promised of it. What is running is
/// promised the most it may use, whether or not it uses it yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HostMemory {
    /// What the host has.
    pub total: u64,
    /// What it could give out now without swapping, as the kernel estimates it.
    pub available: u64,
    /// What is kept for the host itself.
    pub reserve: u64,
    /// What a VM may use beyond its guest's memory.
    pub overhead: u64,
    /// The environments' VMs that are running.
    pub vms: u64,
    /// What is promised to them, overhead included.
    pub vms_promised: u64,
    /// What is promised to profile builds, overhead included.
    pub builds_promised: u64,
}

impl HostMemory {
    /// The most that one more VM may use, overhead included.
    pub fn free(&self) -> u64 {
        self.total
            .saturating_sub(self.reserve)
            .saturating_sub(self.vms_promised)
            .saturating_sub(self.builds_promised)
            .min(self.available)
    }

    /// The most memory a guest may have for its VM to fit, in MiB: what [`check`](Self::check)
    /// allows.
    pub fn largest_guest_mib(&self) -> u64 {
        self.free().saturating_sub(self.overhead) >> 20
    }

    /// Whether a VM fits whose guest has `guest`.
    pub fn check(&self, guest: MemoryMib) -> Result<(), NoMemory> {
        let needs = (u64::from(guest.get()) << 20).saturating_add(self.overhead);
        let would_be = [self.reserve, self.vms_promised, self.builds_promised]
            .into_iter()
            .fold(needs, u64::saturating_add);
        if would_be > self.total {
            return Err(NoMemory::Promised { needs, host: *self });
        }
        if needs > self.available {
            return Err(NoMemory::Unavailable {
                needs,
                reserve: self.reserve,
            });
        }
        Ok(())
    }
}

/// Why a VM doesn't fit in the host's memory. The catalog's builder keeps a refusal's text and
/// compares it with the last one, so it says nothing that changes from moment to moment.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NoMemory {
    /// What is promised already leaves too little.
    #[error(
        "not enough memory on the host for {} MiB, overhead included: it has {} MiB, with {} MiB \
         kept for the host and {} MiB promised to {} running VMs and {} MiB to a profile build",
        needs >> 20, host.total >> 20, host.reserve >> 20, host.vms_promised >> 20, host.vms,
        host.builds_promised >> 20
    )]
    Promised {
        /// What the VM may use, overhead included, in bytes.
        needs: u64,
        /// The host's memory.
        host: HostMemory,
    },
    /// The promises leave room, but something else on the host has taken it.
    #[error(
        "not enough memory on the host for {} MiB, overhead included: other programs on it use \
         more than the {} MiB kept for them",
        needs >> 20, reserve >> 20
    )]
    Unavailable {
        /// What the VM may use, overhead included, in bytes.
        needs: u64,
        /// What is kept for the host, in bytes.
        reserve: u64,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const GIB: u64 = 1 << 30;

    fn gib(gib: u32) -> MemoryMib {
        (gib << 10).try_into().unwrap()
    }

    fn idle(total: u64, available: u64) -> HostMemory {
        HostMemory {
            total,
            available,
            reserve: 2 * GIB,
            overhead: 256 << 20,
            ..HostMemory::default()
        }
    }

    #[test]
    fn a_vm_fits_up_to_the_reserve() {
        let host = HostMemory {
            vms: 2,
            vms_promised: 8 * GIB,
            builds_promised: 2 * GIB - (256 << 20),
            ..idle(16 * GIB, 15 * GIB)
        };
        assert_eq!(host.free(), 4 * GIB + (256 << 20));
        assert_eq!(host.check(gib(4)), Ok(()));
        let refused = host.check(4097.try_into().unwrap()).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "not enough memory on the host for 4353 MiB, overhead included: it has 16384 MiB, \
             with 2048 MiB kept for the host and 8192 MiB promised to 2 running VMs and 1792 MiB \
             to a profile build"
        );
    }

    #[test]
    fn the_largest_guest_is_the_last_that_fits() {
        for host in [
            idle(16 << 30, 15 << 30),
            idle(16 << 30, (3 << 30) + 12_345),
            HostMemory {
                vms: 2,
                vms_promised: 9 << 30,
                ..idle(16 << 30, 15 << 30)
            },
        ] {
            let largest = u32::try_from(host.largest_guest_mib()).unwrap();
            assert_eq!(host.check(largest.try_into().unwrap()), Ok(()));
            assert!(host.check((largest + 1).try_into().unwrap()).is_err());
        }
        assert_eq!(idle(16 << 30, 0).largest_guest_mib(), 0);
    }

    #[test]
    fn what_others_on_the_host_took_is_not_given_out() {
        let host = idle(16 * GIB, 3 * GIB);
        assert_eq!(host.free(), 3 * GIB);
        assert_eq!(host.check(gib(2)), Ok(()));
        assert_eq!(
            host.check(gib(3)),
            Err(NoMemory::Unavailable {
                needs: 3 * GIB + (256 << 20),
                reserve: 2 * GIB
            })
        );
    }

    #[test]
    fn amounts_too_large_to_add_are_refused() {
        let host = HostMemory {
            reserve: u64::MAX,
            ..idle(16 * GIB, 16 * GIB)
        };
        assert_eq!(host.free(), 0);
        assert!(host.check(gib(1)).is_err());
        let host = HostMemory {
            overhead: u64::MAX,
            ..idle(16 * GIB, 16 * GIB)
        };
        assert!(host.check(gib(1)).is_err());
    }
}
