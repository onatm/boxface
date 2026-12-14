//! The keys that detach from a terminal, in Docker's `detachKeys` form: `ctrl-]`, or a
//! sequence such as `ctrl-p,ctrl-q`.

use std::fmt;
use std::str::FromStr;

/// A sequence of keys that detaches; each is a byte the terminal sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachKeys {
    keys: Vec<u8>,
    text: String,
}

/// Why a detach key isn't one.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is not a detach sequence: one or more keys separated by commas, each a character \
     or ctrl- and one of a-z, @, [, \\, ], ^ and _"
)]
pub struct InvalidDetachKeys(String);

impl FromStr for DetachKeys {
    type Err = InvalidDetachKeys;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidDetachKeys(text.to_owned());
        let keys = text
            .split(',')
            .map(|key| key_byte(key.trim()).ok_or_else(invalid))
            .collect::<Result<Vec<u8>, _>>()?;
        Ok(Self {
            keys,
            text: text.to_owned(),
        })
    }
}

/// The byte a key sends: a printable ASCII character as itself, `ctrl-x` as a control code.
fn key_byte(key: &str) -> Option<u8> {
    if let Some(name) = key.strip_prefix("ctrl-") {
        let [c] = name.as_bytes() else {
            return None;
        };
        return match c.to_ascii_lowercase() {
            c @ b'a'..=b'z' => Some(c - b'a' + 1),
            b'@' => Some(0),
            c @ (b'[' | b'\\' | b']' | b'^' | b'_') => Some(c - b'@'),
            _ => None,
        };
    }
    match key.as_bytes() {
        [c] if c.is_ascii_graphic() => Some(*c),
        _ => None,
    }
}

impl fmt::Display for DetachKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// What typed input holds, once the detach keys are looked for in it.
#[derive(Debug, PartialEq, Eq)]
pub enum Typed {
    /// Bytes for the terminal; any that began the detach sequence and didn't finish it are
    /// given back.
    Pass(Vec<u8>),
    /// The sequence was typed: detach, after passing on what came before it.
    Detach(Vec<u8>),
}

/// Watches typed input for the detach sequence, which may come split over reads.
#[derive(Debug)]
pub struct Watch {
    keys: Vec<u8>,
    /// How much of the sequence the last bytes typed matched; held back until it is known.
    matched: usize,
}

impl Watch {
    pub fn new(keys: &DetachKeys) -> Self {
        Self {
            keys: keys.keys.clone(),
            matched: 0,
        }
    }

    pub fn typed(&mut self, input: &[u8]) -> Typed {
        let mut pass = Vec::with_capacity(input.len());
        for &byte in input {
            if byte == self.keys[self.matched] {
                self.matched += 1;
                if self.matched == self.keys.len() {
                    return Typed::Detach(pass);
                }
            } else {
                // What was held back wasn't the sequence: it goes on, with this byte, which
                // may itself begin the sequence.
                pass.extend_from_slice(&self.keys[..self.matched]);
                if byte == self.keys[0] {
                    self.matched = 1;
                } else {
                    self.matched = 0;
                    pass.push(byte);
                }
            }
        }
        Typed::Pass(pass)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn keys_are_read_as_docker_writes_them() {
        assert_eq!("ctrl-]".parse::<DetachKeys>().unwrap().keys, [0x1d]);
        assert_eq!(
            "ctrl-p,ctrl-q".parse::<DetachKeys>().unwrap().keys,
            [0x10, 0x11]
        );
        assert_eq!("ctrl-\\".parse::<DetachKeys>().unwrap().keys, [0x1c]);
        assert_eq!("ctrl-p,q".parse::<DetachKeys>().unwrap().keys, [0x10, b'q']);
        for bad in ["", "ctrl-", "ctrl-1", "ctrl-ab", "enter", "ctrl-p,"] {
            assert!(bad.parse::<DetachKeys>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_sequence_detaches_even_split_over_reads() {
        let keys = "ctrl-p,ctrl-q".parse().unwrap();
        let mut watch = Watch::new(&keys);
        assert_eq!(watch.typed(b"ls\x10"), Typed::Pass(b"ls".to_vec()));
        assert_eq!(watch.typed(b"\x11rest"), Typed::Detach(Vec::new()));
    }

    #[test]
    fn a_sequence_begun_and_not_finished_is_passed_on() {
        let keys = "ctrl-p,ctrl-q".parse().unwrap();
        let mut watch = Watch::new(&keys);
        assert_eq!(watch.typed(b"\x10"), Typed::Pass(Vec::new()));
        assert_eq!(watch.typed(b"a"), Typed::Pass(b"\x10a".to_vec()));
        assert_eq!(
            watch.typed(b"\x10\x10\x11"),
            Typed::Detach(b"\x10".to_vec())
        );
    }

    #[test]
    fn one_key_detaches_at_once() {
        let mut watch = Watch::new(&"ctrl-]".parse().unwrap());
        assert_eq!(
            watch.typed(b"echo\x1dmore"),
            Typed::Detach(b"echo".to_vec())
        );
    }
}
