//! What an environment is given: vCPUs, memory and a data disk.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::InvalidValue;

macro_rules! amount {
    ($(#[$doc:meta])* $name:ident, $what:literal, $min:literal, $unit:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "u32", into = "u32")]
        pub struct $name(u32);

        impl $name {
            /// The smallest amount allowed.
            pub const MIN: u32 = $min;

            /// The amount as a number.
            pub fn get(self) -> u32 {
                self.0
            }
        }

        impl TryFrom<u32> for $name {
            type Error = InvalidValue;

            fn try_from(value: u32) -> Result<Self, Self::Error> {
                if value < $min {
                    return Err(InvalidValue::new(
                        $what,
                        concat!("must be at least ", $min, $unit),
                    ));
                }
                Ok(Self(value))
            }
        }

        impl From<$name> for u32 {
            fn from(amount: $name) -> Self {
                amount.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!("{}", $unit), self.0)
            }
        }
    };
}

amount!(
    /// vCPUs, at least 1.
    Vcpus,
    "vcpus",
    1,
    ""
);
amount!(
    /// Memory in MiB, at least 128.
    MemoryMib,
    "memory",
    128,
    " MiB"
);
amount!(
    /// A data disk's size in GiB, at least 1.
    DiskGib,
    "disk",
    1,
    " GiB"
);

/// What an environment is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Resources {
    /// Its vCPUs.
    pub vcpus: Vcpus,
    /// Its memory.
    pub memory: MemoryMib,
    /// Its data disk's size.
    pub disk: DiskGib,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_have_a_minimum() {
        assert!(Vcpus::try_from(0).is_err());
        assert!(MemoryMib::try_from(127).is_err());
        assert!(MemoryMib::try_from(128).is_ok());
        assert!(DiskGib::try_from(0).is_err());
    }
}
