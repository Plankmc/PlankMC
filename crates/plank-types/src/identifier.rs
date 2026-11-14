//! Namespaced identifiers (`namespace:path`), called `ResourceLocation`/`Identifier` in vanilla.

use std::fmt;
use std::str::FromStr;

/// The namespace used when an identifier is written without one.
pub const DEFAULT_NAMESPACE: &str = "minecraft";

/// A validated namespaced identifier such as `minecraft:stone`.
///
/// Validation follows vanilla: the namespace may contain `[a-z0-9_.-]` and the path may also
/// contain `/`. Both parts must be non-empty.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identifier {
    /// Full text `namespace:path`, stored once so that `as_str` is free.
    full: Box<str>,
    /// Byte index of the `:` separator inside `full`.
    colon: usize,
}

/// Why a string is not a valid [`Identifier`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentifierError {
    /// The namespace part is empty or contains a forbidden character.
    #[error("invalid namespace in identifier `{0}`")]
    InvalidNamespace(String),
    /// The path part is empty or contains a forbidden character.
    #[error("invalid path in identifier `{0}`")]
    InvalidPath(String),
}

const fn is_namespace_char(c: u8) -> bool {
    matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-')
}

const fn is_path_char(c: u8) -> bool {
    is_namespace_char(c) || c == b'/'
}

impl Identifier {
    /// Builds an identifier from its two parts, validating both.
    pub fn new(namespace: &str, path: &str) -> Result<Self, IdentifierError> {
        let full = format!("{namespace}:{path}");
        if namespace.is_empty() || !namespace.bytes().all(is_namespace_char) {
            return Err(IdentifierError::InvalidNamespace(full));
        }
        if path.is_empty() || !path.bytes().all(is_path_char) {
            return Err(IdentifierError::InvalidPath(full));
        }
        Ok(Self {
            colon: namespace.len(),
            full: full.into_boxed_str(),
        })
    }

    /// Builds a `minecraft:` identifier.
    pub fn minecraft(path: &str) -> Result<Self, IdentifierError> {
        Self::new(DEFAULT_NAMESPACE, path)
    }

    /// Parses `namespace:path`, or `path` alone (which implies `minecraft:`).
    pub fn parse(text: &str) -> Result<Self, IdentifierError> {
        match text.split_once(':') {
            Some((namespace, path)) => Self::new(namespace, path),
            None => Self::new(DEFAULT_NAMESPACE, text),
        }
    }

    /// The namespace part, e.g. `minecraft`.
    pub fn namespace(&self) -> &str {
        &self.full[..self.colon]
    }

    /// The path part, e.g. `stone`.
    pub fn path(&self) -> &str {
        &self.full[self.colon + 1..]
    }

    /// The full `namespace:path` text.
    pub fn as_str(&self) -> &str {
        &self.full
    }
}

impl FromStr for Identifier {
    type Err = IdentifierError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.full)
    }
}

impl fmt::Debug for Identifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identifier({})", self.full)
    }
}

impl serde::Serialize for Identifier {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.full)
    }
}

impl<'de> serde::Deserialize<'de> for Identifier {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_with_and_without_namespace() {
        let a = Identifier::parse("stone").unwrap();
        assert_eq!(a.namespace(), "minecraft");
        assert_eq!(a.path(), "stone");
        assert_eq!(a.as_str(), "minecraft:stone");

        let b = Identifier::parse("plank:worldgen/flat").unwrap();
        assert_eq!(b.namespace(), "plank");
        assert_eq!(b.path(), "worldgen/flat");
    }

    #[test]
    fn rejects_invalid_characters() {
        assert!(matches!(
            Identifier::parse("Minecraft:stone"),
            Err(IdentifierError::InvalidNamespace(_))
        ));
        assert!(matches!(
            Identifier::parse("minecraft:Stone"),
            Err(IdentifierError::InvalidPath(_))
        ));
        assert!(Identifier::parse("minecraft:").is_err());
        assert!(Identifier::parse(":stone").is_err());
        assert!(Identifier::parse("a/b:c").is_err());
    }

    #[test]
    fn ordering_matches_full_text() {
        let mut ids: Vec<Identifier> = ["minecraft:b", "minecraft:a/z", "minecraft:a"]
            .into_iter()
            .map(|s| Identifier::parse(s).unwrap())
            .collect();
        ids.sort();
        let sorted: Vec<&str> = ids.iter().map(Identifier::as_str).collect();
        assert_eq!(sorted, ["minecraft:a", "minecraft:a/z", "minecraft:b"]);
    }
}
