//! The values the catalog checks where they enter: aliases, staged sources, digests, template
//! names, and an image named either way.

use std::fmt;
use std::str::FromStr;

use boxface_core::{ImageId, InvalidValue};
use serde::{Deserialize, Serialize};

/// Whether `value` is a lowercase letter, then up to 62 lowercase letters, digits and hyphens.
fn lowercase_name(value: &str) -> bool {
    let mut chars = value.chars();
    let starts = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    starts
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && value.len() <= 63
}

macro_rules! text_value {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// The value as text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<&str> for $name {
            type Error = InvalidValue;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::try_from(value.to_owned())
            }
        }

        impl FromStr for $name {
            type Err = InvalidValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::try_from(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

text_value!(
    /// A name an image is known by, such as `main`, which can be pointed at another image without
    /// changing the environments made from it: a lowercase letter, then up to 62 lowercase
    /// letters, digits and hyphens, and not a UUID, so that an [`ImageRef`] is never ambiguous.
    ImageAlias
);

impl TryFrom<String> for ImageAlias {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if !lowercase_name(&value) || value.parse::<ImageId>().is_ok() {
            return Err(InvalidValue::new(
                "image alias",
                "must be a lowercase letter, then up to 62 lowercase letters, digits and \
                 hyphens, and not a UUID",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// A directory in the worker's imports directory, holding an image to import: a lowercase
    /// letter or digit, then up to 63 lowercase letters, digits, dots, underscores and hyphens.
    ImportSource
);

impl TryFrom<String> for ImportSource {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut chars = value.chars();
        let starts = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let rest = chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
        if !starts || !rest || value.len() > 64 {
            return Err(InvalidValue::new(
                "import source",
                "must be a lowercase letter or digit, then up to 63 lowercase letters, digits, \
                 dots, underscores and hyphens",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// What an image holds, as `sha256:` and 64 lowercase hex digits: the hash of each of its
    /// files' names and contents, in order. Two imports with one digest are one image.
    ImageDigest
);

impl TryFrom<String> for ImageDigest {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let hex = value.strip_prefix("sha256:");
        if !hex.is_some_and(|hex| {
            hex.len() == 64 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        }) {
            return Err(InvalidValue::new(
                "image digest",
                "must be sha256: and 64 lowercase hex digits",
            ));
        }
        Ok(Self(value))
    }
}

text_value!(
    /// A template's name, unique among its owner's templates: a lowercase letter, then up to 62
    /// lowercase letters, digits and hyphens. The one named `default` fills in what a create
    /// leaves out ([`TemplateName::default_template`]).
    TemplateName
);

impl TemplateName {
    /// `default`: the template that fills in what a create and the template it names leave
    /// out, if its owner saved one.
    pub fn default_template() -> Self {
        Self("default".to_owned())
    }
}

impl TryFrom<String> for TemplateName {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if !lowercase_name(&value) {
            return Err(InvalidValue::new(
                "template name",
                "must be a lowercase letter, then up to 62 lowercase letters, digits and hyphens",
            ));
        }
        Ok(Self(value))
    }
}

/// An image, named by its id or by an alias, which is looked up when an environment is
/// created. As text, a UUID is an id and anything else an alias.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum ImageRef {
    /// The image with this id.
    Id(ImageId),
    /// The image this alias points to when it is looked up.
    Alias(ImageAlias),
}

impl TryFrom<String> for ImageRef {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.parse::<ImageId>() {
            Ok(id) => Ok(Self::Id(id)),
            Err(_) => ImageAlias::try_from(value)
                .map(Self::Alias)
                .map_err(|_| InvalidValue::new("image", "must be an image id or an alias")),
        }
    }
}

impl FromStr for ImageRef {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl From<ImageRef> for String {
    fn from(image: ImageRef) -> Self {
        image.to_string()
    }
}

impl fmt::Display for ImageRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Id(id) => id.fmt(f),
            Self::Alias(alias) => alias.fmt(f),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn an_alias_is_a_lowercase_name_and_never_a_uuid() {
        assert!(ImageAlias::try_from("main").is_ok());
        assert!(ImageAlias::try_from("ubuntu-24").is_ok());
        assert!(ImageAlias::try_from("Main").is_err());
        assert!(ImageAlias::try_from("1main").is_err());
        assert!(ImageAlias::try_from(ImageId::new().to_string()).is_err());
    }

    #[test]
    fn an_image_ref_reads_a_uuid_as_an_id_and_a_name_as_an_alias() {
        let id = ImageId::new();
        assert_eq!(
            id.to_string().parse::<ImageRef>().unwrap(),
            ImageRef::Id(id)
        );
        assert_eq!(
            "main".parse::<ImageRef>().unwrap(),
            ImageRef::Alias(ImageAlias::try_from("main").unwrap())
        );
        assert!("not an image".parse::<ImageRef>().is_err());
    }

    #[test]
    fn a_source_stays_inside_the_imports_directory() {
        assert!(ImportSource::try_from("ubuntu-24.04_1").is_ok());
        assert!(ImportSource::try_from("..").is_err());
        assert!(ImportSource::try_from(".hidden").is_err());
        assert!(ImportSource::try_from("a/b").is_err());
    }

    #[test]
    fn a_digest_is_sha256_and_64_hex_digits() {
        let hex = "0".repeat(64);
        assert!(ImageDigest::try_from(format!("sha256:{hex}")).is_ok());
        assert!(ImageDigest::try_from(hex.clone()).is_err());
        assert!(ImageDigest::try_from(format!("sha256:{}", "A".repeat(64))).is_err());
    }
}
