//! A profile's spec, the flake made from it, and what a build of its drive is made from.

use std::fmt;
use std::str::FromStr;

use boxface_core::{InvalidValue, OwnerId, ProfileDriveId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::name::text_value;

/// The packages every profile has, which Boxface's guest uses: `git` and `tmux`. A spec that
/// lists them lists nothing more.
pub const REQUIRED_PACKAGES: [&str; 2] = ["git", "tmux"];

/// The most packages a spec lists.
const MAX_PACKAGES: usize = 300;
/// The longest module, in bytes.
const MAX_MODULE: usize = 64 << 10;

/// What a profile puts in the home: the packages, or a Home Manager module, which lists its
/// own packages, plus whether unfree packages may be built, and dotfiles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileSpec {
    /// The packages, or a module.
    pub home: Home,
    /// Whether nixpkgs may build unfree packages.
    pub unfree: Unfree,
    /// A dotfiles repository to render into the home, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dotfiles: Option<Dotfiles>,
}

/// The home's packages, or a module that says what it holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Home {
    /// These packages, and [`REQUIRED_PACKAGES`].
    Packages(Packages),
    /// A Home Manager module, `user.nix`, beside [`REQUIRED_PACKAGES`].
    Module(Module),
}

/// Whether nixpkgs may build unfree packages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unfree {
    /// Only free packages.
    Refused,
    /// Unfree packages too.
    Allowed,
}

impl Unfree {
    fn nix(self) -> &'static str {
        match self {
            Self::Refused => "false",
            Self::Allowed => "true",
        }
    }
}

/// A spec's packages, sorted, each once, without [`REQUIRED_PACKAGES`]: at most 300 as given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<NixAttribute>", into = "Vec<NixAttribute>")]
pub struct Packages(Vec<NixAttribute>);

impl Packages {
    /// The packages, sorted.
    pub fn as_slice(&self) -> &[NixAttribute] {
        &self.0
    }
}

impl TryFrom<Vec<NixAttribute>> for Packages {
    type Error = InvalidValue;

    fn try_from(mut packages: Vec<NixAttribute>) -> Result<Self, Self::Error> {
        if packages.len() > MAX_PACKAGES {
            return Err(InvalidValue::new("packages", "must be at most 300"));
        }
        packages.retain(|package| !REQUIRED_PACKAGES.contains(&package.as_str()));
        packages.sort();
        packages.dedup();
        Ok(Self(packages))
    }
}

impl From<Packages> for Vec<NixAttribute> {
    fn from(packages: Packages) -> Self {
        packages.0
    }
}

text_value!(
    /// A nixpkgs attribute, such as `ripgrep` or `python3Packages.requests`: dot-separated
    /// parts, each a letter or underscore, then letters, digits, underscores, hyphens and
    /// apostrophes; at most 100 bytes.
    NixAttribute
);

impl TryFrom<String> for NixAttribute {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let part = |part: &str| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '\''))
        };
        if value.len() > 100 || !value.split('.').all(part) {
            return Err(InvalidValue::new(
                "package",
                "must be a nixpkgs attribute name, such as ripgrep or python3Packages.requests",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// A Home Manager module: text, at most 64 KiB, with no NUL.
    Module
);

impl TryFrom<String> for Module {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || value.len() > MAX_MODULE || value.contains('\0') {
            return Err(InvalidValue::new(
                "module",
                "must be text of at most 64 KiB, with no NUL",
            ));
        }
        Ok(Self(value))
    }
}

/// A dotfiles repository, rendered into the home with chezmoi when the drive is built.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dotfiles {
    /// Where to clone it from.
    pub repository: Repository,
    /// The branch, tag or commit; the repository's default branch if left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<GitRef>,
}

text_value!(
    /// A public git repository's URL: `https://`, a host, and a path, without credentials, a
    /// query or a fragment.
    Repository
);

impl TryFrom<String> for Repository {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let host = value
            .strip_prefix("https://")
            .and_then(|rest| rest.split('/').next());
        let plain = !value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '?' | '#' | '\\'));
        if !plain || host.is_none_or(str::is_empty) {
            return Err(InvalidValue::new(
                "dotfiles repository",
                "must be a public https URL without credentials, a query or a fragment",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// A git branch, tag or commit: a letter or digit, then up to 199 letters, digits, dots,
    /// underscores, slashes and hyphens, with no `..`.
    GitRef
);

impl TryFrom<String> for GitRef {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut chars = value.chars();
        let valid = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
            && value.len() <= 200
            && !value.contains("..");
        if !valid {
            return Err(InvalidValue::new(
                "dotfiles reference",
                "must be a branch, tag or commit",
            ));
        }
        Ok(Self(value))
    }
}

/// The files of a profile's flake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flake {
    /// `flake.nix`.
    pub nix: String,
    /// `flake.lock`.
    pub lock: String,
    /// `user.nix`, the user's own Home Manager module, if any.
    pub user: Option<String>,
}

/// What a profile drive is built from: whose build cache it uses, its flake, and its dotfiles.
/// Its [`drive`](BuildInputs::drive) is their hash, so a drive is built once for whatever
/// gives the same inputs, and a change to the flake Boxface generates, or to the pins it uses,
/// is a new drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildInputs {
    /// Whose build cache to use: builds of one owner share their Nix store.
    pub owner: OwnerId,
    /// The flake.
    pub flake: Flake,
    /// Dotfiles to put in the home, if any.
    pub dotfiles: Option<Dotfiles>,
}

impl BuildInputs {
    /// The drive these inputs build: the SHA-256 of each part's name and contents, each
    /// prefixed with its length.
    pub fn drive(&self) -> ProfileDriveId {
        let mut parts: Vec<(&str, &str)> = vec![
            ("owner", self.owner.as_str()),
            ("flake.nix", &self.flake.nix),
            ("flake.lock", &self.flake.lock),
        ];
        if let Some(user) = &self.flake.user {
            parts.push(("user.nix", user));
        }
        if let Some(dotfiles) = &self.dotfiles {
            parts.push(("dotfiles", dotfiles.repository.as_str()));
            if let Some(reference) = &dotfiles.reference {
                parts.push(("dotfiles reference", reference.as_str()));
            }
        }
        let mut hash = Sha256::new();
        for (name, contents) in parts {
            for part in [name, contents] {
                hash.update(format!("{}:", part.len()));
                hash.update(part);
            }
        }
        ProfileDriveId::from_sha256(hash.finalize().into())
    }
}

/// A `flake.lock` that pins nixpkgs and Home Manager, which every profile's flake uses. The
/// app reads it from a file its configuration names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlakeLock {
    text: String,
    nixpkgs: Pin,
    home_manager: Pin,
}

/// A GitHub repository at a commit.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
struct Pin {
    owner: String,
    repo: String,
    rev: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Lock {
    nodes: Nodes,
}

#[derive(Deserialize)]
struct Nodes {
    nixpkgs: Locked,
    #[serde(rename = "home-manager")]
    home_manager: Locked,
}

#[derive(Deserialize)]
struct Locked {
    locked: Pin,
}

impl FlakeLock {
    /// The lock in `text`, which must pin `nixpkgs` and `home-manager` to GitHub commits.
    pub fn parse(text: String) -> Result<Self, InvalidValue> {
        let invalid = || {
            InvalidValue::new(
                "flake.lock",
                "must pin nixpkgs and home-manager, each to a GitHub owner, repository and commit",
            )
        };
        let lock: Lock = serde_json::from_str(&text).map_err(|_| invalid())?;
        let plain = |pin: &Pin| {
            pin.kind == "github"
                && [&pin.owner, &pin.repo, &pin.rev].iter().all(|part| {
                    !part.is_empty()
                        && part
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                })
        };
        let (nixpkgs, home_manager) = (lock.nodes.nixpkgs.locked, lock.nodes.home_manager.locked);
        if !plain(&nixpkgs) || !plain(&home_manager) {
            return Err(invalid());
        }
        Ok(Self {
            text,
            nixpkgs,
            home_manager,
        })
    }

    /// The lock's text.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The flake for `spec`: a Home Manager configuration for the guest's `dev` user, with
    /// [`REQUIRED_PACKAGES`], the spec's packages or module, and nixpkgs and Home Manager as
    /// this lock pins them.
    pub fn flake(&self, spec: &ProfileSpec) -> Flake {
        let mut packages: Vec<&str> = REQUIRED_PACKAGES.to_vec();
        let (user, modules) = match &spec.home {
            Home::Packages(listed) => {
                packages.extend(listed.as_slice().iter().map(NixAttribute::as_str));
                (None, "")
            }
            Home::Module(module) => (Some(module.as_str().to_owned()), "            ./user.nix\n"),
        };
        let (nixpkgs, home_manager) = (&self.nixpkgs, &self.home_manager);
        let nix = format!(
            r#"{{
  inputs = {{
    nixpkgs.url = "github:{}/{}/{}";
    home-manager = {{
      url = "github:{}/{}/{}";
      inputs.nixpkgs.follows = "nixpkgs";
    }};
  }};

  outputs = {{ nixpkgs, home-manager, ... }}:
    let
      pkgs = import nixpkgs {{
        system = "x86_64-linux";
        config.allowUnfree = {};
      }};
    in
    {{
      homeConfigurations.dev = home-manager.lib.homeManagerConfiguration {{
        inherit pkgs;
        modules = [
          {{
            home.username = "dev";
            home.homeDirectory = "/home/dev";
            home.stateVersion = "26.05";
            home.packages = with pkgs; [ {} ];
          }}
{}        ];
      }};
    }};
}}
"#,
            nixpkgs.owner,
            nixpkgs.repo,
            nixpkgs.rev,
            home_manager.owner,
            home_manager.repo,
            home_manager.rev,
            spec.unfree.nix(),
            packages.join(" "),
            modules,
        );
        Flake {
            nix,
            lock: self.text.clone(),
            user,
        }
    }
}
