//! Each environment's network: a /30 from the pool, a tap device, and the host's nftables
//! ruleset.

use std::net::Ipv4Addr;

use boxface_worker::{NftTable, Pool, TapPrefix};

/// The addresses of slot `index`, if the pool has it: the host's address is the first of the
/// /30, the guest's the second.
pub(crate) fn slot(pool: Pool, index: u32) -> Option<Addressing> {
    (index < pool.slots()).then(|| {
        let first = u32::from(pool.base()) + index * 4;
        Addressing {
            index,
            host: Ipv4Addr::from(first + 1),
            guest: Ipv4Addr::from(first + 2),
        }
    })
}

/// The slot kept for profile builds: the last.
pub(crate) fn build_slot(pool: Pool) -> Addressing {
    let last = pool.slots() - 1;
    let first = u32::from(pool.base()) + last * 4;
    Addressing {
        index: last,
        host: Ipv4Addr::from(first + 1),
        guest: Ipv4Addr::from(first + 2),
    }
}

/// The tap device of profile builds. Its name has letters past `f`, so it is never an
/// environment's.
pub(crate) fn build_device(taps: &TapPrefix) -> String {
    format!("{}build", taps.as_str())
}

/// One environment's addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Addressing {
    pub index: u32,
    pub host: Ipv4Addr,
    pub guest: Ipv4Addr,
}

impl Addressing {
    /// The kernel's `ip=` boot argument that gives the guest its address.
    pub fn boot_arg(self) -> String {
        format!("ip={}::{}:255.255.255.252::eth0:off", self.guest, self.host)
    }

    /// The guest's MAC address, made from its IPv4 address.
    pub fn guest_mac(self) -> String {
        let [a, b, c, d] = self.guest.octets();
        format!("06:00:{a:02x}:{b:02x}:{c:02x}:{d:02x}")
    }
}
/// The host's nftables ruleset, applied whole at start. VMs may reach the internet, through
/// the host's address translation, and nothing else: not the host itself, not each other, not
/// private or link-local ranges, and not a tailnet.
pub(crate) fn ruleset(table: &NftTable, pool: Pool, taps: &TapPrefix) -> String {
    let table = table.as_str();
    let taps = format!("{}*", taps.as_str());
    format!(
        r#"table inet {table}
delete table inet {table}
table inet {table} {{
	chain input {{
		type filter hook input priority filter; policy accept;
		iifname "{taps}" ct state established,related accept
		iifname "{taps}" drop
	}}
	chain forward {{
		type filter hook forward priority filter; policy accept;
		iifname "{taps}" oifname "{taps}" drop
		iifname "{taps}" ip daddr {{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, 169.254.0.0/16 }} drop
		iifname "{taps}" ip6 daddr fd7a:115c:a1e0::/48 drop
		iifname "{taps}" accept
		oifname "{taps}" ct state established,related accept
		oifname "{taps}" drop
	}}
	chain postrouting {{
		type nat hook postrouting priority srcnat; policy accept;
		ip saddr {pool} oifname != "{taps}" masquerade
	}}
}}
"#
    )
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_pool_hands_out_slash_30s_and_keeps_the_last_for_builds() {
        let pool: Pool = "172.20.0.0/16".parse().unwrap();
        assert_eq!(pool.slots(), 16384);
        let first = slot(pool, 0).unwrap();
        assert_eq!(first.host, Ipv4Addr::new(172, 20, 0, 1));
        assert_eq!(first.guest, Ipv4Addr::new(172, 20, 0, 2));
        assert_eq!(slot(pool, 1).unwrap().guest, Ipv4Addr::new(172, 20, 0, 6));
        assert_eq!(slot(pool, 16384), None);
        assert_eq!(build_slot(pool).host, Ipv4Addr::new(172, 20, 255, 253));
        assert_eq!(
            first.boot_arg(),
            "ip=172.20.0.2::172.20.0.1:255.255.255.252::eth0:off"
        );
        assert_eq!(first.guest_mac(), "06:00:ac:14:00:02");
    }

    #[test]
    fn the_ruleset_names_the_pool_and_the_taps() {
        let rules = ruleset(
            &"boxface".parse().unwrap(),
            "172.20.0.0/16".parse().unwrap(),
            &"bfx".parse().unwrap(),
        );
        assert!(rules.starts_with("table inet boxface\ndelete table inet boxface\n"));
        assert!(rules.contains(r#"ip saddr 172.20.0.0/16 oifname != "bfx*" masquerade"#));
        assert!(rules.contains(r#"iifname "bfx*" oifname "bfx*" drop"#));
    }
}

mod ops {
    //! Making and removing an environment's network on the host.

    use std::os::unix::fs::{PermissionsExt, chown};

    use boxface_core::EnvironmentId;

    use super::{Addressing, build_slot, slot};
    use crate::BackendError;
    use crate::firecracker::command::{self, Link, Unit};
    use crate::firecracker::{Firecracker, io, unit_name};

    /// The file in an environment's directory that holds its slot.
    const SLOT: &str = "network";

    impl Firecracker {
        /// The addresses an environment was given, if it was.
        pub(in crate::firecracker) async fn addressing(
            &self,
            environment: EnvironmentId,
        ) -> Result<Option<Addressing>, BackendError> {
            let path = self.environment_dir(environment).join(SLOT);
            let text = match tokio::fs::read_to_string(&path).await {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(io(&path, e)),
            };
            let index: u32 = text
                .trim()
                .parse()
                .map_err(|_| BackendError::new(format!("{}: not a slot", path.display())))?;
            slot(self.config.pool, index).map(Some).ok_or_else(|| {
                BackendError::new(format!(
                    "{}: slot {index} is outside the pool {}",
                    path.display(),
                    self.config.pool
                ))
            })
        }

        /// The environment's addresses, picking the lowest free slot if it has none yet.
        async fn allocate(&self, environment: EnvironmentId) -> Result<Addressing, BackendError> {
            let _held = self.allocating.lock().await;
            if let Some(addressing) = self.addressing(environment).await? {
                return Ok(addressing);
            }
            let mut used = std::collections::BTreeSet::new();
            for other in self.environments().await? {
                if let Some(addressing) = self.addressing(other).await? {
                    used.insert(addressing.index);
                }
            }
            let pool = self.config.pool;
            let index = (0..build_slot(pool).index)
                .find(|index| !used.contains(index))
                .ok_or_else(|| BackendError::new(format!("the network pool {pool} is full")))?;
            let addressing = slot(pool, index)
                .ok_or_else(|| BackendError::new(format!("slot {index} is outside {pool}")))?;

            let dir = self.environment_dir(environment);
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| io(&dir, e))?;
            tokio::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o710))
                .await
                .map_err(|e| io(&dir, e))?;
            chown(&dir, Some(self.vm_uid), Some(self.guest_gid)).map_err(|e| io(&dir, e))?;
            let partial = dir.join("network.partial");
            tokio::fs::write(&partial, format!("{index}\n"))
                .await
                .map_err(|e| io(&partial, e))?;
            let path = dir.join(SLOT);
            tokio::fs::rename(&partial, &path)
                .await
                .map_err(|e| io(&path, e))?;
            Ok(addressing)
        }

        pub(in crate::firecracker) async fn create_network(
            &self,
            environment: EnvironmentId,
        ) -> Result<(), BackendError> {
            let addressing = self.allocate(environment).await?;
            let tap = self.config.tap_prefix.device(environment);
            if command::link(&tap).await? == Link::Missing {
                let uid = self.vm_uid.to_string();
                command::run(
                    "ip",
                    ["tuntap", "add", "dev", &tap, "mode", "tap", "user", &uid],
                )
                .await?;
            }
            let address = format!("{}/30", addressing.host);
            command::run("ip", ["addr", "replace", &address, "dev", &tap]).await?;
            command::run("ip", ["link", "set", "dev", &tap, "up"]).await?;
            Ok(())
        }

        pub(in crate::firecracker) async fn remove_network(
            &self,
            environment: EnvironmentId,
        ) -> Result<(), BackendError> {
            let unit = unit_name(environment);
            if command::unit(&unit).await? == Unit::Running {
                return Err(BackendError::new(format!(
                    "environment {environment}'s VM is still running"
                )));
            }
            // One that failed is kept, with how it ended; the others are gone already.
            let _ = command::run("systemctl", ["reset-failed", &unit]).await;
            let tap = self.config.tap_prefix.device(environment);
            if command::link(&tap).await? == Link::Exists {
                command::run("ip", ["link", "del", "dev", &tap]).await?;
            }
            self.stop_listening(environment);
            let dir = self.environment_dir(environment);
            match tokio::fs::remove_dir_all(&dir).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&dir, e)),
                _ => Ok(()),
            }
        }
    }
}
