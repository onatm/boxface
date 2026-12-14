//! Values checked where they are read, so a request can't hold an invalid one.

use std::fmt;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

/// Why a value in a request is invalid.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidValue {
    /// A path that doesn't start at `/`.
    #[error("{0}: not an absolute path")]
    RelativePath(String),
    /// A string holding a NUL byte, which no path, argument or variable may hold.
    #[error("a NUL byte in {0:?}")]
    Nul(String),
    /// A command with no program.
    #[error("an empty argv")]
    EmptyArgv,
    /// A variable name that is empty or holds `=`.
    #[error("{0:?}: not a variable name")]
    VariableName(String),
    /// A port outside 1–65535.
    #[error("{0}: not a port")]
    Port(u32),
    /// A process name that is empty, longer than 64 bytes, or holds something other than
    /// letters, digits, `-`, `_` and `.`.
    #[error("{0:?}: not a process name")]
    ProcessName(String),
    /// A terminal name that is empty, longer than 64 bytes, or holds something other than
    /// letters, digits, `-`, `_` and `.`.
    #[error("{0:?}: not a terminal name")]
    TerminalName(String),
    /// A scrollback of no bytes, or of more than [`MAX_SCROLLBACK`](crate::MAX_SCROLLBACK).
    #[error("{0}: scrollback must be 1 to {max} bytes", max = crate::MAX_SCROLLBACK)]
    Scrollback(u64),
}

fn no_nul(s: &str) -> Result<(), InvalidValue> {
    if s.contains('\0') {
        return Err(InvalidValue::Nul(s.to_owned()));
    }
    Ok(())
}

/// An absolute path in the guest. Paths cross the protocol as protobuf strings, so a path
/// that isn't UTF-8 can't be named.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GuestPath(PathBuf);

impl GuestPath {
    /// The path.
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl TryFrom<String> for GuestPath {
    type Error = InvalidValue;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        no_nul(&s)?;
        if !s.starts_with('/') {
            return Err(InvalidValue::RelativePath(s));
        }
        Ok(Self(PathBuf::from(s)))
    }
}

impl TryFrom<&str> for GuestPath {
    type Error = InvalidValue;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::try_from(s.to_owned())
    }
}

impl From<GuestPath> for String {
    fn from(path: GuestPath) -> Self {
        // Only a `String` makes a `GuestPath`, so the path is always UTF-8.
        path.0.to_string_lossy().into_owned()
    }
}

impl fmt::Display for GuestPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(f)
    }
}

/// A program and its arguments: never empty. No shell runs unless the program is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argv(Vec<String>);

impl Argv {
    /// The program.
    pub fn program(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }

    /// The arguments after the program.
    pub fn args(&self) -> &[String] {
        self.0.get(1..).unwrap_or_default()
    }
}

impl TryFrom<Vec<String>> for Argv {
    type Error = InvalidValue;

    fn try_from(argv: Vec<String>) -> Result<Self, Self::Error> {
        if argv.is_empty() {
            return Err(InvalidValue::EmptyArgv);
        }
        argv.iter().try_for_each(|a| no_nul(a))?;
        Ok(Self(argv))
    }
}

impl From<Argv> for Vec<String> {
    fn from(argv: Argv) -> Self {
        argv.0
    }
}

/// A variable added to a process's environment: a name that is not empty and holds no `=`.
/// Passed to the process only, never written to disk.
#[derive(Clone, PartialEq, Eq)]
pub struct Variable {
    name: String,
    value: String,
}

impl Variable {
    /// The variable's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The variable's value.
    pub fn value(&self) -> &str {
        &self.value
    }
}

impl TryFrom<(String, String)> for Variable {
    type Error = InvalidValue;

    fn try_from((name, value): (String, String)) -> Result<Self, Self::Error> {
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err(InvalidValue::VariableName(name));
        }
        no_nul(&value)?;
        Ok(Self { name, value })
    }
}

impl TryFrom<crate::v1::Variable> for Variable {
    type Error = InvalidValue;

    fn try_from(v: crate::v1::Variable) -> Result<Self, Self::Error> {
        Self::try_from((v.name, v.value))
    }
}

impl From<Variable> for crate::v1::Variable {
    fn from(v: Variable) -> Self {
        Self {
            name: v.name,
            value: v.value,
        }
    }
}

impl fmt::Debug for Variable {
    // A value may be a secret: it never reaches a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}=…", self.name)
    }
}

/// A TCP port in the guest, 1–65535.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Port(NonZeroU16);

impl Port {
    /// The port number.
    pub fn get(self) -> u16 {
        self.0.get()
    }
}

impl TryFrom<u32> for Port {
    type Error = InvalidValue;

    fn try_from(port: u32) -> Result<Self, Self::Error> {
        u16::try_from(port)
            .ok()
            .and_then(NonZeroU16::new)
            .map(Self)
            .ok_or(InvalidValue::Port(port))
    }
}

impl From<Port> for u32 {
    fn from(port: Port) -> Self {
        port.get().into()
    }
}

/// The name a background process is known by: 1–64 bytes of letters, digits, `-`, `_` and `.`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessName(String);

impl fmt::Display for ProcessName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl ProcessName {
    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProcessName {
    type Error = InvalidValue;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        if !is_name(&s) {
            return Err(InvalidValue::ProcessName(s));
        }
        Ok(Self(s))
    }
}

/// 1–64 bytes of letters, digits, `-`, `_` and `.`.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The name a terminal is known by: 1–64 bytes of letters, digits, `-`, `_` and `.`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TerminalName(String);

impl fmt::Display for TerminalName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TerminalName {
    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TerminalName {
    type Error = InvalidValue;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        if !is_name(&s) {
            return Err(InvalidValue::TerminalName(s));
        }
        Ok(Self(s))
    }
}

impl TryFrom<&str> for TerminalName {
    type Error = InvalidValue;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::try_from(s.to_owned())
    }
}

impl From<TerminalName> for String {
    fn from(name: TerminalName) -> Self {
        name.0
    }
}

/// How many bytes of its latest output a terminal keeps for the clients that attach to it:
/// 1 to [`MAX_SCROLLBACK`](crate::MAX_SCROLLBACK).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scrollback(u32);

impl Scrollback {
    /// The bytes.
    pub fn get(self) -> usize {
        // At most MAX_SCROLLBACK, which fits a usize.
        self.0 as usize
    }
}

impl TryFrom<u32> for Scrollback {
    type Error = InvalidValue;

    fn try_from(bytes: u32) -> Result<Self, Self::Error> {
        if bytes == 0 || bytes as usize > crate::MAX_SCROLLBACK {
            return Err(InvalidValue::Scrollback(bytes.into()));
        }
        Ok(Self(bytes))
    }
}

impl From<Scrollback> for u32 {
    fn from(scrollback: Scrollback) -> Self {
        scrollback.0
    }
}

impl From<ProcessName> for String {
    fn from(name: ProcessName) -> Self {
        name.0
    }
}

impl From<InvalidValue> for tonic::Status {
    fn from(e: InvalidValue) -> Self {
        Self::invalid_argument(e.to_string())
    }
}
