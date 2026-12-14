//! The values the secrets check where they enter: names, consumers, variables, bindings and
//! the values themselves.

use std::collections::BTreeSet;
use std::fmt;

use boxface_core::{InvalidValue, text_value};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The most bytes a secret's value has: 8 KiB.
pub const MOST_VALUE_BYTES: usize = 8 * 1024;

/// Variables never bound, since a program's environment depends on them: these, and any that
/// starts with `LD_`.
pub const RESERVED_VARIABLES: [&str; 11] = [
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "PWD", "TERM", "TMPDIR", "IFS", "ENV", "BASH_ENV",
];

text_value!(
    /// A secret's name, unique among its owner's secrets: a lowercase letter, then up to 62
    /// lowercase letters, digits and hyphens.
    SecretName
);

impl TryFrom<String> for SecretName {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut chars = value.chars();
        let starts = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        let rest = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !starts || !rest || value.len() > 63 {
            return Err(InvalidValue::new(
                "secret name",
                "must be a lowercase letter, then up to 62 lowercase letters, digits and hyphens",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// A command a secret is given to, such as `gh`: a lowercase letter or digit, then up to 63
    /// lowercase letters, digits, dots, underscores, pluses and hyphens. Not `session`, which
    /// is [`Consumer::Session`].
    CommandName
);

impl TryFrom<String> for CommandName {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut chars = value.chars();
        let starts = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let rest = chars.all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+' | '-')
        });
        if !starts || !rest || value.len() > 64 || value == SESSION {
            return Err(InvalidValue::new(
                "command name",
                "must be a lowercase letter or digit, then up to 63 lowercase letters, digits, \
                 dots, underscores, pluses and hyphens, and not `session`",
            ));
        }
        Ok(Self(value))
    }
}

const SESSION: &str = "session";

/// What a secret is given to: one command, or every program in a session.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Consumer {
    /// Every program in a session: written `session`.
    Session,
    /// One command, by name.
    Command(CommandName),
}

impl TryFrom<String> for Consumer {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == SESSION {
            return Ok(Self::Session);
        }
        CommandName::try_from(value)
            .map(Self::Command)
            .map_err(|_| {
                InvalidValue::new(
                    "consumer",
                    "must be a command name such as `gh`, or `session`",
                )
            })
    }
}

impl std::str::FromStr for Consumer {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl From<Consumer> for String {
    fn from(consumer: Consumer) -> Self {
        match consumer {
            Consumer::Session => SESSION.to_owned(),
            Consumer::Command(command) => command.into(),
        }
    }
}

impl fmt::Display for Consumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session => f.write_str(SESSION),
            Self::Command(command) => command.fmt(f),
        }
    }
}

text_value!(
    /// An environment variable a secret is given as: an uppercase letter or underscore, then
    /// up to 127 uppercase letters, digits and underscores. Not one of
    /// [`RESERVED_VARIABLES`], and not starting with `LD_`.
    Variable
);

impl TryFrom<String> for Variable {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut chars = value.chars();
        let starts = chars
            .next()
            .is_some_and(|c| c.is_ascii_uppercase() || c == '_');
        let rest = chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !starts || !rest || value.len() > 128 {
            return Err(InvalidValue::new(
                "variable",
                "must be an uppercase letter or underscore, then up to 127 uppercase letters, \
                 digits and underscores",
            ));
        }
        if RESERVED_VARIABLES.contains(&value.as_str()) || value.starts_with("LD_") {
            return Err(InvalidValue::new(
                "variable",
                "is one a program's environment depends on, so it is never bound",
            ));
        }
        Ok(Self(value))
    }
}

/// A secret given to a consumer as a variable. Each consumer's variable is bound by one secret
/// of its owner's at most.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Binding {
    /// What it is given to.
    pub consumer: Consumer,
    /// The variable it is given as.
    pub variable: Variable,
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} for {}", self.variable, self.consumer)
    }
}

/// A binding as it is typed: `CONSUMER=VARIABLE`, such as `gh=GH_TOKEN` or
/// `session=GITHUB_TOKEN`, with spaces around either side allowed.
impl std::str::FromStr for Binding {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (consumer, variable) = text.split_once('=').ok_or(InvalidValue::new(
            "binding",
            "must be written CONSUMER=VARIABLE, such as gh=GH_TOKEN or session=GITHUB_TOKEN",
        ))?;
        Ok(Self {
            consumer: consumer.trim().parse()?,
            variable: variable.trim().parse()?,
        })
    }
}

/// A secret's bindings, each once, in order. Written as a list; a binding in it twice is
/// refused. May be empty: a secret that is stored and given to nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Binding>", into = "Vec<Binding>")]
pub struct Bindings(BTreeSet<Binding>);

impl Bindings {
    /// Each binding, in order.
    pub fn iter(&self) -> impl Iterator<Item = &Binding> {
        self.0.iter()
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl TryFrom<Vec<Binding>> for Bindings {
    type Error = InvalidValue;

    fn try_from(list: Vec<Binding>) -> Result<Self, Self::Error> {
        let mut set = BTreeSet::new();
        for binding in list {
            if !set.insert(binding) {
                return Err(InvalidValue::new(
                    "bindings",
                    "bind a consumer's variable twice; each is bound once",
                ));
            }
        }
        Ok(Self(set))
    }
}

impl From<Bindings> for Vec<Binding> {
    fn from(bindings: Bindings) -> Self {
        bindings.0.into_iter().collect()
    }
}

impl<'a> IntoIterator for &'a Bindings {
    type Item = &'a Binding;
    type IntoIter = std::collections::btree_set::Iter<'a, Binding>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// A secret's value: 1 to [`MOST_VALUE_BYTES`] bytes of text with no NUL. Never printed, and
/// cleared from memory when dropped; it is written only where it is sent, with
/// [`SecretValue::expose`].
#[derive(Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct SecretValue(Zeroizing<String>);

impl SecretValue {
    /// The value itself, for where it is sealed or sent.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SecretValue {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let value = Zeroizing::new(value);
        if value.is_empty() || value.len() > MOST_VALUE_BYTES || value.contains('\0') {
            return Err(InvalidValue::new(
                "secret value",
                "must be 1 to 8192 bytes with no NUL",
            ));
        }
        Ok(Self(value))
    }
}

impl TryFrom<&str> for SecretValue {
    type Error = InvalidValue;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::try_from(value.to_owned())
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(..)")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn names_are_checked_as_go_checks_them() {
        assert!(SecretName::try_from("github-token").is_ok());
        for bad in ["", "Github", "1token", "a_b", &"a".repeat(64)] {
            assert!(SecretName::try_from(bad).is_err(), "{bad:?}");
        }
        assert!(CommandName::try_from("g++").is_ok());
        assert!(CommandName::try_from("session").is_err());
        assert!(Variable::try_from("GH_TOKEN").is_ok());
        for bad in ["gh_token", "1A", "PATH", "LD_PRELOAD", "BASH_ENV"] {
            assert!(Variable::try_from(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_binding_is_typed_consumer_equals_variable() {
        let binding: Binding = " gh = GH_TOKEN ".parse().unwrap();
        assert_eq!(
            binding.consumer,
            Consumer::Command("gh".try_into().unwrap())
        );
        assert_eq!(binding.variable.as_str(), "GH_TOKEN");
        let session: Binding = "session=GITHUB_TOKEN".parse().unwrap();
        assert_eq!(session.consumer, Consumer::Session);
        for bad in ["gh", "GH_TOKEN=gh", "gh=PATH", "=GH_TOKEN", "gh="] {
            assert!(bad.parse::<Binding>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn session_is_its_own_consumer() {
        let consumer: Consumer = serde_json::from_str(r#""session""#).unwrap();
        assert_eq!(consumer, Consumer::Session);
        let consumer: Consumer = serde_json::from_str(r#""gh""#).unwrap();
        assert_eq!(consumer.to_string(), "gh");
        assert!(serde_json::from_str::<Consumer>(r#""GH""#).is_err());
    }

    #[test]
    fn a_binding_given_twice_is_refused() {
        let twice =
            r#"[{"consumer":"gh","variable":"GH_TOKEN"},{"consumer":"gh","variable":"GH_TOKEN"}]"#;
        let refused = serde_json::from_str::<Bindings>(twice).unwrap_err();
        assert!(refused.to_string().contains("twice"), "{refused}");
    }

    #[test]
    fn a_value_is_never_printed() {
        let value = SecretValue::try_from("hunter2").unwrap();
        assert_eq!(format!("{value:?}"), "SecretValue(..)");
        assert!(SecretValue::try_from("").is_err());
        assert!(SecretValue::try_from("a\0b").is_err());
        assert!(SecretValue::try_from("a".repeat(MOST_VALUE_BYTES)).is_ok());
        assert!(SecretValue::try_from("a".repeat(MOST_VALUE_BYTES + 1)).is_err());
    }
}
