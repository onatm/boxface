//! Ids and the values checked once, where they enter: an image's digest, an environment's name,
//! an owner, an idempotency key and a request's hash.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::InvalidValue;

macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// A new, random id.
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            /// The id as a UUID.
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl From<Uuid> for $name {
            fn from(uuid: Uuid) -> Self {
                Self(uuid)
            }
        }

        impl FromStr for $name {
            type Err = InvalidValue;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::try_parse(s)
                    .map(Self)
                    .map_err(|_| InvalidValue::new($what, "is not a UUID"))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.hyphenated().fmt(f)
            }
        }
    };
}

uuid_id!(
    /// An environment's id.
    EnvironmentId,
    "environment id"
);
uuid_id!(
    /// A data disk's id.
    DiskId,
    "disk id"
);
uuid_id!(
    /// An operation's id.
    OperationId,
    "operation id"
);
/// Whether `value` is `sha256:` and 64 lowercase hex digits.
fn sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    })
}

macro_rules! digest_id {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// The id of a SHA-256 digest.
            pub fn from_sha256(digest: [u8; 32]) -> Self {
                let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
                Self(format!("sha256:{hex}"))
            }

            /// The id as text, `sha256:` and the hex digits.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// The 64 hex digits alone, which name its files.
            pub fn hex(&self) -> &str {
                self.0.get("sha256:".len()..).unwrap_or_default()
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidValue;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                if !sha256(&value) {
                    return Err(InvalidValue::new(
                        $what,
                        "must be sha256: and 64 lowercase hex digits",
                    ));
                }
                Ok(Self(value))
            }
        }

        impl FromStr for $name {
            type Err = InvalidValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::try_from(value.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

digest_id!(
    /// An image's id, which is what it holds: `sha256:` and 64 lowercase hex digits, the hash
    /// of each of its files' names, a newline, and their contents, in order. Two images with
    /// the same files are one image, so every host gives them one id. The hex digits name its
    /// directory. Core takes it as given: images are the catalog's.
    ImageId,
    "image id"
);

digest_id!(
    /// A profile drive's id: `sha256:` and 64 lowercase hex digits, the hash of what its build
    /// is made from, so two profiles that would build the same drive share one. The hex digits
    /// name its file. Core takes it as given: profiles are the catalog's.
    ProfileDriveId,
    "profile drive id"
);

/// Whose a resource is. Core never looks an owner up: with no users there is one, with an OIDC
/// identity it is the issuer and subject, and in an app it is whatever the app's identity says.
/// 1 to 255 bytes, with no control characters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct OwnerId(String);

impl OwnerId {
    /// The owner as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for OwnerId {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        text("owner id", &value, 255)?;
        Ok(Self(value))
    }
}

impl FromStr for OwnerId {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl TryFrom<&str> for OwnerId {
    type Error = InvalidValue;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl From<OwnerId> for String {
    fn from(id: OwnerId) -> Self {
        id.0
    }
}

impl fmt::Display for OwnerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An environment's name: a lowercase letter, then up to 62 lowercase letters, digits and
/// hyphens. Unique among an owner's environments that aren't deleted, so a deleted one's name
/// can be used again.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EnvironmentName(String);

impl EnvironmentName {
    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for EnvironmentName {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut chars = value.chars();
        let starts = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        let rest = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !starts || !rest || value.len() > 63 {
            return Err(InvalidValue::new(
                "environment name",
                "must be a lowercase letter, then up to 62 lowercase letters, digits and hyphens",
            ));
        }
        Ok(Self(value))
    }
}

impl FromStr for EnvironmentName {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl TryFrom<&str> for EnvironmentName {
    type Error = InvalidValue;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl From<EnvironmentName> for String {
    fn from(name: EnvironmentName) -> Self {
        name.0
    }
}

impl fmt::Display for EnvironmentName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A key the caller sends so that sending a request again doesn't do it twice. Scoped to the
/// owner and the kind of operation, and kept as long as the operation is. 1 to 255 bytes, with no
/// control characters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for IdempotencyKey {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        text("idempotency key", &value, 255)?;
        Ok(Self(value))
    }
}

impl FromStr for IdempotencyKey {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl TryFrom<&str> for IdempotencyKey {
    type Error = InvalidValue;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl From<IdempotencyKey> for String {
    fn from(key: IdempotencyKey) -> Self {
        key.0
    }
}

impl fmt::Display for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The SHA-256 of a request as it was sent, before anything in it was resolved. A key sent
/// again with the same hash gets the first operation back; with another hash it is refused.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestHash([u8; 32]);

impl RequestHash {
    /// The hash of `request`, the request's bytes in a form that is the same each time it is
    /// sent.
    pub fn of(request: &[u8]) -> Self {
        Self(Sha256::digest(request).into())
    }

    /// The hash's bytes.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<[u8; 32]> for RequestHash {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl FromStr for RequestHash {
    type Err = InvalidValue;

    /// Parses 64 lowercase hex digits.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidValue::new("request hash", "is not 64 lowercase hex digits");
        let digits = s.as_bytes();
        if digits.len() != 64 {
            return Err(invalid());
        }
        let digit = |d: u8| match d {
            b'0'..=b'9' => Some(d - b'0'),
            b'a'..=b'f' => Some(d - b'a' + 10),
            _ => None,
        };
        let mut bytes = [0; 32];
        for (byte, [high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
            *byte = digit(*high).ok_or_else(invalid)? << 4 | digit(*low).ok_or_else(invalid)?;
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for RequestHash {
    /// 64 lowercase hex digits.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for RequestHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RequestHash({self})")
    }
}

/// Checks text that is stored and shown as it is: not empty, at most `max` bytes, and no
/// control characters.
fn text(what: &'static str, value: &str, max: usize) -> Result<(), InvalidValue> {
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(InvalidValue::new(
            what,
            "must be 1 to 255 bytes, without control characters",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn names_owners_and_keys_are_parsed() {
        assert_eq!("dev".parse::<EnvironmentName>().unwrap().as_str(), "dev");
        assert!("Dev".parse::<EnvironmentName>().is_err());
        assert_eq!("alice".parse::<OwnerId>().unwrap().as_str(), "alice");
        assert!("".parse::<OwnerId>().is_err());
        assert_eq!("k1".parse::<IdempotencyKey>().unwrap().as_str(), "k1");
        assert!("".parse::<IdempotencyKey>().is_err());
    }

    #[test]
    fn an_image_id_is_a_sha256_digest() {
        let hex = "0a".repeat(32);
        let id = ImageId::try_from(format!("sha256:{hex}")).unwrap();
        assert_eq!(id.hex(), hex);
        assert!(ImageId::try_from(hex.clone()).is_err());
        assert!(ImageId::try_from(format!("sha256:{}", "0A".repeat(32))).is_err());
        assert!(ImageId::try_from(format!("sha256:{}", &hex[1..])).is_err());
    }

    #[test]
    fn a_digest_id_is_made_from_its_digest() {
        let id = ProfileDriveId::from_sha256([0xab; 32]);
        assert_eq!(id.as_str(), format!("sha256:{}", "ab".repeat(32)));
        assert_eq!(id.as_str().parse::<ProfileDriveId>().unwrap(), id);
    }

    #[test]
    fn names_follow_the_rule() {
        for good in ["a", "dev", "my-env-2", &format!("a{}", "b".repeat(62))] {
            assert!(EnvironmentName::try_from(good).is_ok(), "{good}");
        }
        for bad in ["", "2dev", "-dev", "Dev", "dev_1", "dev.1", &"a".repeat(64)] {
            assert!(EnvironmentName::try_from(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn owners_and_keys_are_text_without_control_characters() {
        assert!(OwnerId::try_from("https://id.example|user-1").is_ok());
        assert!(OwnerId::try_from("").is_err());
        assert!(OwnerId::try_from("a\nb").is_err());
        assert!(IdempotencyKey::try_from("x".repeat(256)).is_err());
    }

    #[test]
    fn a_hash_reads_back_as_written() {
        let hash = RequestHash::of(b"environment.create\0{}");
        let text = hash.to_string();
        assert_eq!(text.len(), 64);
        assert_eq!(text.parse::<RequestHash>().unwrap(), hash);
        assert!(text.to_uppercase().parse::<RequestHash>().is_err());
    }

    #[test]
    fn ids_are_uuids() {
        let id = EnvironmentId::new();
        assert_eq!(id.to_string().parse::<EnvironmentId>().unwrap(), id);
        assert!("env-1".parse::<EnvironmentId>().is_err());
    }
}
