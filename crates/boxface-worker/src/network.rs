//! The network values `worker.toml` holds: the pool each environment's addresses come from,
//! the start of tap device names, and the nftables table.

use std::net::Ipv4Addr;
use std::str::FromStr;

use boxface_core::{EnvironmentId, InvalidValue};

/// The IPv4 range each environment gets a /30 from: the host's address is the first of it,
/// the guest's the second. The last /30 is kept for profile builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pool {
    base: Ipv4Addr,
    bits: u8,
}

impl Pool {
    /// The pool `base/bits`. `base` must have no bits set past the prefix, and the prefix must
    /// leave room for at least two /30s.
    pub fn new(base: Ipv4Addr, bits: u8) -> Result<Self, InvalidValue> {
        if bits > 29 {
            return Err(InvalidValue::new("pool", "a pool must be /29 or larger"));
        }
        let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
        if u32::from(base) & !mask != 0 {
            return Err(InvalidValue::new("pool", "has bits set past its prefix"));
        }
        Ok(Self { base, bits })
    }

    /// Its first address.
    pub fn base(self) -> Ipv4Addr {
        self.base
    }

    /// How many /30s it holds.
    pub fn slots(self) -> u32 {
        1 << (32 - u32::from(self.bits) - 2)
    }
}

impl std::fmt::Display for Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.base, self.bits)
    }
}

impl FromStr for Pool {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidValue::new("pool", "must be an IPv4 prefix such as 172.20.0.0/16");
        let (base, bits) = s.split_once('/').ok_or_else(invalid)?;
        Self::new(
            base.parse().map_err(|_| invalid())?,
            bits.parse().map_err(|_| invalid())?,
        )
    }
}
/// The start of every tap device's name: one to three lowercase letters or digits, so that a
/// name with an environment's id fits Linux's 15 characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapPrefix(String);

impl TapPrefix {
    /// The prefix.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The tap device of `environment`: the prefix, then as much of its id as fits.
    pub fn device(&self, environment: EnvironmentId) -> String {
        let mut name = self.0.clone();
        name.extend(
            environment
                .as_uuid()
                .simple()
                .to_string()
                .chars()
                .take(15 - self.0.len()),
        );
        name
    }
}

impl FromStr for TapPrefix {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = (1..=3).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if valid {
            Ok(Self(s.to_owned()))
        } else {
            Err(InvalidValue::new(
                "tap prefix",
                "must be one to three lowercase letters or digits",
            ))
        }
    }
}

/// The name of the nftables table the worker owns: lowercase letters, digits and `_`, at
/// most 32. Applying the ruleset replaces the whole table, so no other program may use it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NftTable(String);

impl FromStr for NftTable {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let valid = (1..=32).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if valid {
            Ok(Self(s.to_owned()))
        } else {
            Err(InvalidValue::new(
                "nftables table",
                "must be up to 32 lowercase letters, digits or underscores",
            ))
        }
    }
}

impl NftTable {
    /// The table's name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_pool_must_be_a_prefix_with_room() {
        for bad in [
            "172.20.0.1/16",
            "172.20.0.0/30",
            "172.20.0.0",
            "x/16",
            "172.20.0.0/33",
        ] {
            assert!(bad.parse::<Pool>().is_err(), "{bad}");
        }
        assert!("10.0.0.0/29".parse::<Pool>().is_ok());
    }

    #[test]
    fn a_tap_device_name_fits_in_15_characters() {
        let prefix: TapPrefix = "bfx".parse().unwrap();
        let id: EnvironmentId = "0190c6f0-1234-7abc-8def-0123456789ab".parse().unwrap();
        assert_eq!(prefix.device(id), "bfx0190c6f01234");
        let short: TapPrefix = "b".parse().unwrap();
        assert_eq!(short.device(id).len(), 15);
        for bad in ["", "bfxy", "BFX", "b-x"] {
            assert!(bad.parse::<TapPrefix>().is_err(), "{bad}");
        }
    }
}
