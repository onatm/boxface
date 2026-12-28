//! The values the secrets check where they enter: variables, commands, scopes and the values
//! themselves.

use std::collections::BTreeSet;
use std::fmt;

use boxface_core::{InvalidValue, text_value};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The most bytes a secret's value has: 8 KiB.
pub const MOST_VALUE_BYTES: usize = 8 * 1024;

/// Variables that are never secrets, since a program's environment depends on them: these,
/// and any that starts with `LD_`.
pub const RESERVED_VARIABLES: [&str; 11] = [
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "PWD", "TERM", "TMPDIR", "IFS", "ENV", "BASH_ENV",
];

text_value!(
    /// The environment variable a secret is, which names it among its owner's secrets: an
    /// uppercase letter or underscore, then up to 127 uppercase letters, digits and
    /// underscores. Not one of [`RESERVED_VARIABLES`], and not starting with `LD_`.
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
                "is one a program's environment depends on, so it is never a secret",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// A command a secret is given to, by its program's file name, such as `gh`: a lowercase
    /// letter or digit, then up to 63 lowercase letters, digits, dots, underscores, pluses and
    /// hyphens.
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
        if !starts || !rest || value.len() > 64 {
            return Err(InvalidValue::new(
                "command name",
                "must be a lowercase letter or digit, then up to 63 lowercase letters, digits, \
                 dots, underscores, pluses and hyphens",
            ));
        }
        Ok(Self(value))
    }
}

/// Who gets a secret: every program, or only the commands named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Every program: written `"everywhere"`.
    Everywhere,
    /// Only these commands, by their programs' file names: written `{"only": ["gh", "git"]}`.
    Only(Commands),
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Everywhere => f.write_str("every program"),
            Self::Only(commands) => write!(f, "only {commands}"),
        }
    }
}

/// The commands a secret is given to only: one at least, each once, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<CommandName>", into = "Vec<CommandName>")]
pub struct Commands(BTreeSet<CommandName>);

impl Commands {
    /// Each command, in order.
    pub fn iter(&self) -> impl Iterator<Item = &CommandName> {
        self.0.iter()
    }
}

impl TryFrom<Vec<CommandName>> for Commands {
    type Error = InvalidValue;

    fn try_from(list: Vec<CommandName>) -> Result<Self, Self::Error> {
        let mut set = BTreeSet::new();
        for command in list {
            if !set.insert(command) {
                return Err(InvalidValue::new("commands", "name a command twice"));
            }
        }
        if set.is_empty() {
            return Err(InvalidValue::new(
                "commands",
                "name one at least; a secret for every program is everywhere",
            ));
        }
        Ok(Self(set))
    }
}

impl From<Commands> for Vec<CommandName> {
    fn from(commands: Commands) -> Self {
        commands.0.into_iter().collect()
    }
}

impl<'a> IntoIterator for &'a Commands {
    type Item = &'a CommandName;
    type IntoIter = std::collections::btree_set::Iter<'a, CommandName>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Commands as they are written: separated by spaces or commas, such as `gh git`.
impl fmt::Display for Commands {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.0.iter().map(CommandName::as_str).collect();
        f.write_str(&names.join(" "))
    }
}

impl std::str::FromStr for Commands {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.split(|c: char| c.is_whitespace() || c == ',')
            .filter(|word| !word.is_empty())
            .map(CommandName::try_from)
            .collect::<Result<Vec<_>, _>>()
            .and_then(Self::try_from)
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

impl std::str::FromStr for SecretValue {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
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
    fn variables_and_commands_are_checked() {
        assert!(CommandName::try_from("g++").is_ok());
        assert!(CommandName::try_from("Gh").is_err());
        assert!(Variable::try_from("GH_TOKEN").is_ok());
        for bad in ["gh_token", "1A", "PATH", "LD_PRELOAD", "BASH_ENV"] {
            assert!(Variable::try_from(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_scope_is_everywhere_or_only_some_commands() {
        let everywhere: Scope = serde_json::from_str(r#""everywhere""#).unwrap();
        assert_eq!(everywhere, Scope::Everywhere);
        assert_eq!(everywhere.to_string(), "every program");
        let only: Scope = serde_json::from_str(r#"{"only": ["git", "gh"]}"#).unwrap();
        assert_eq!(only.to_string(), "only gh git");
        assert_eq!(
            serde_json::to_string(&only).unwrap(),
            r#"{"only":["gh","git"]}"#
        );
        for bad in [
            r#"{"only": []}"#,
            r#"{"only": ["gh", "gh"]}"#,
            r#""session""#,
        ] {
            assert!(serde_json::from_str::<Scope>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn commands_are_typed_with_spaces_or_commas() {
        let commands: Commands = " gh,git  npm ".parse().unwrap();
        assert_eq!(commands.to_string(), "gh git npm");
        assert!("".parse::<Commands>().is_err());
        assert!("gh Gh".parse::<Commands>().is_err());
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
