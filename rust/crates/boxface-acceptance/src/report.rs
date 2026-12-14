//! What passed and what failed, as it happens.

use crate::Fallible;

/// The checks so far.
#[derive(Debug, Default)]
pub struct Report {
    failed: u32,
}

impl Report {
    /// Starts a section.
    pub fn section(&self, title: &str) {
        println!("== {title}");
    }

    /// Records a check.
    pub fn check(&mut self, name: &str, passed: bool) {
        if passed {
            println!("PASS  {name}");
        } else {
            println!("FAIL  {name}");
            self.failed += 1;
        }
    }

    /// Says something that helps read the checks.
    pub fn note(&self, note: impl std::fmt::Display) {
        println!("      {note}");
    }

    /// A section's outcome: what it gives on, or `None` when it stopped, as a failure.
    pub fn settle<T>(&mut self, section: &str, outcome: Fallible<T>) -> Option<T> {
        match outcome {
            Ok(value) => Some(value),
            Err(error) => {
                println!("FAIL  {section} stopped: {error}");
                self.failed += 1;
                None
            }
        }
    }

    /// Whether every check passed.
    pub fn passed(&self) -> bool {
        self.failed == 0
    }
}

/// An error with this message.
pub fn failure(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    message.into().into()
}
