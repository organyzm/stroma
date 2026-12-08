// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stable identifiers: `slug~key`.
//!
//! The **key** is short, random and never changes: it alone resolves a node.
//! The **slug** is readable, follows renames, and former slugs keep resolving
//! (the store keeps their history). A reference given by a person is either
//! `slug~key` or the key alone ([`NodeRef`]).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Alphabet of keys: digits and lowercase letters without `i`, `l`, `o`, `u`.
pub const KEY_ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// Length of generated keys (30 bits). Parsing accepts
/// [`KEY_MIN_LEN`]..=[`KEY_MAX_LEN`] so the length can grow later.
pub const KEY_LEN: usize = 6;
/// Shortest key accepted when parsing.
pub const KEY_MIN_LEN: usize = 4;
/// Longest key accepted when parsing.
pub const KEY_MAX_LEN: usize = 16;
/// Longest slug.
pub const SLUG_MAX_LEN: usize = 48;
/// Separator between slug and key.
pub const ID_SEPARATOR: char = '~';

/// An identifier or name that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("invalid key {0:?}")]
    Key(String),
    #[error("invalid slug {0:?}")]
    Slug(String),
    #[error("invalid node reference {0:?}")]
    Ref(String),
    #[error("invalid Matrix user id {0:?}")]
    UserId(String),
    #[error("invalid kind name {0:?}")]
    Kind(String),
    #[error("invalid room id {0:?}")]
    RoomId(String),
    #[error("invalid name: {0}")]
    Name(String),
    #[error("invalid alias {0:?}")]
    Alias(String),
}

/// The stable, random part of an identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeKey(String);

impl NodeKey {
    /// Parses a key: [`KEY_MIN_LEN`] to [`KEY_MAX_LEN`] characters of [`KEY_ALPHABET`].
    pub fn parse(s: &str) -> Result<Self, IdError> {
        let ok = (KEY_MIN_LEN..=KEY_MAX_LEN).contains(&s.len())
            && s.bytes().all(|b| KEY_ALPHABET.contains(&b));
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::Key(s.to_owned()))
        }
    }

    /// Builds a key of [`KEY_LEN`] characters from the low bits of `bits`.
    /// The caller provides the randomness (the domain does no I/O).
    pub fn from_entropy(bits: u64) -> Self {
        let mut out = String::with_capacity(KEY_LEN);
        for i in (0..KEY_LEN).rev() {
            let idx = ((bits >> (i * 5)) & 31) as usize;
            out.push(char::from(KEY_ALPHABET[idx]));
        }
        Self(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for NodeKey {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<NodeKey> for String {
    fn from(k: NodeKey) -> String {
        k.0
    }
}

impl FromStr for NodeKey {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, IdError> {
        Self::parse(s)
    }
}

impl fmt::Display for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The readable part of an identifier: lowercase ASCII letters and digits
/// separated by single hyphens, at most [`SLUG_MAX_LEN`] characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Slug(String);

impl Slug {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        let ok = !s.is_empty()
            && s.len() <= SLUG_MAX_LEN
            && s.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::Slug(s.to_owned()))
        }
    }

    /// Derives a slug from a display name: lowercase, common Latin accents
    /// folded, anything else becomes a hyphen. Never fails (`space` when
    /// nothing is left).
    pub fn from_name(name: &str) -> Self {
        let mut out = String::new();
        let mut pending_dash = false;
        'outer: for c in name.chars() {
            for lc in c.to_lowercase() {
                let folded: Option<String> = if lc.is_ascii_alphanumeric() {
                    Some(lc.to_string())
                } else {
                    fold_accent(lc).map(str::to_owned)
                };
                match folded {
                    Some(s) => {
                        if pending_dash && !out.is_empty() {
                            out.push('-');
                        }
                        pending_dash = false;
                        out.push_str(&s);
                    }
                    None => pending_dash = true,
                }
                if out.len() >= SLUG_MAX_LEN {
                    break 'outer;
                }
            }
        }
        out.truncate(SLUG_MAX_LEN);
        while out.ends_with('-') {
            out.pop();
        }
        if out.is_empty() {
            out.push_str("space");
        }
        Self(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn fold_accent(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => "a",
        'ç' => "c",
        'è' | 'é' | 'ê' | 'ë' => "e",
        'ì' | 'í' | 'î' | 'ï' => "i",
        'ñ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => "o",
        'ù' | 'ú' | 'û' | 'ü' => "u",
        'ý' | 'ÿ' => "y",
        'œ' => "oe",
        'æ' => "ae",
        'ß' => "ss",
        _ => return None,
    })
}

impl TryFrom<String> for Slug {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<Slug> for String {
    fn from(s: Slug) -> String {
        s.0
    }
}

impl FromStr for Slug {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, IdError> {
        Self::parse(s)
    }
}

impl fmt::Display for Slug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A full identifier `slug~key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeId {
    pub slug: Slug,
    pub key: NodeKey,
}

impl NodeId {
    pub fn new(slug: Slug, key: NodeKey) -> Self {
        Self { slug, key }
    }

    pub fn parse(s: &str) -> Result<Self, IdError> {
        let (slug, key) = s
            .rsplit_once(ID_SEPARATOR)
            .ok_or_else(|| IdError::Ref(s.to_owned()))?;
        Ok(Self {
            slug: Slug::parse(slug)?,
            key: NodeKey::parse(key)?,
        })
    }
}

impl TryFrom<String> for NodeId {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<NodeId> for String {
    fn from(id: NodeId) -> String {
        id.to_string()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}{}", self.slug, ID_SEPARATOR, self.key)
    }
}

/// A reference to a node as given by a person or a client: `slug~key`
/// (any slug, current or former) or the key alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum NodeRef {
    Key(NodeKey),
    Id(NodeId),
}

impl NodeRef {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        if s.contains(ID_SEPARATOR) {
            NodeId::parse(s).map(Self::Id)
        } else {
            NodeKey::parse(s).map(Self::Key)
        }
    }

    /// The key, which alone decides which node is meant.
    pub fn key(&self) -> &NodeKey {
        match self {
            Self::Key(k) => k,
            Self::Id(id) => &id.key,
        }
    }
}

impl From<NodeKey> for NodeRef {
    fn from(k: NodeKey) -> Self {
        Self::Key(k)
    }
}

impl From<NodeId> for NodeRef {
    fn from(id: NodeId) -> Self {
        Self::Id(id)
    }
}

impl TryFrom<String> for NodeRef {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<NodeRef> for String {
    fn from(r: NodeRef) -> String {
        r.to_string()
    }
}

impl FromStr for NodeRef {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, IdError> {
        Self::parse(s)
    }
}

impl fmt::Display for NodeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(k) => k.fmt(f),
            Self::Id(id) => id.fmt(f),
        }
    }
}

/// How the slug of a reference matched the node its key designates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlugMatch {
    /// The reference was a key alone.
    Absent,
    /// The current slug.
    Current,
    /// A former slug (the node was renamed).
    Former,
    /// A slug the node never had: the key still decides.
    Unknown,
    /// An alias: a former identifier given at import (D46).
    Alias,
}

/// Longest alias, in bytes.
pub const ALIAS_MAX_LEN: usize = 128;

/// A former identifier of a node, given when it was imported (`stroma
/// import`, D46): it keeps resolving the node, after its key and `slug~key`
/// (a key or an identifier of the node always wins). 1 to
/// [`ALIAS_MAX_LEN`] characters of `A-Z a-z 0-9 . _ - : ~`, starting with a
/// letter or a digit; unique across the graph.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Alias(String);

impl Alias {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        let ok = !s.is_empty()
            && s.len() <= ALIAS_MAX_LEN
            && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
            && s.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'~')
            });
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(IdError::Alias(s.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Alias {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        Self::parse(&s)
    }
}

impl From<Alias> for String {
    fn from(a: Alias) -> String {
        a.0
    }
}

impl fmt::Display for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Checks that a text can name a node: a key, `slug~key` or an alias.
pub fn check_ref_text(s: &str) -> Result<(), IdError> {
    if NodeRef::parse(s).is_ok() || Alias::parse(s).is_ok() {
        Ok(())
    } else {
        Err(IdError::Ref(s.to_owned()))
    }
}

/// A resolved reference: the node's key and its canonical identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub key: NodeKey,
    pub canonical: NodeId,
    pub slug: SlugMatch,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_and_reject_ambiguous_letters() {
        let k = NodeKey::from_entropy(0x3fff_ffff);
        assert_eq!(k.as_str().len(), KEY_LEN);
        assert_eq!(NodeKey::parse(k.as_str()).unwrap(), k);
        assert!(NodeKey::parse("k3x9a2").is_ok());
        for bad in [
            "",
            "abc",
            "k3x9ai",
            "K3X9A2",
            "k3x9a2-",
            "0123456789abcdefg",
        ] {
            assert!(NodeKey::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn distinct_entropy_gives_distinct_keys() {
        let a = NodeKey::from_entropy(1);
        let b = NodeKey::from_entropy(2);
        assert_ne!(a, b);
        assert_eq!(NodeKey::from_entropy(1 << 30), NodeKey::from_entropy(0));
    }

    #[test]
    fn slugs_from_names() {
        assert_eq!(
            Slug::from_name("Corriger le header").as_str(),
            "corriger-le-header"
        );
        assert_eq!(
            Slug::from_name("  Boulangerie Dupont & Fils!! ").as_str(),
            "boulangerie-dupont-fils"
        );
        assert_eq!(
            Slug::from_name("Œuvres complètes — été").as_str(),
            "oeuvres-completes-ete"
        );
        assert_eq!(Slug::from_name("日本").as_str(), "space");
        let long = Slug::from_name(&"a b ".repeat(40));
        assert!(long.as_str().len() <= SLUG_MAX_LEN);
        assert!(Slug::parse(long.as_str()).is_ok());
    }

    #[test]
    fn slug_parse_rules() {
        assert!(Slug::parse("write-copy").is_ok());
        for bad in ["", "-a", "a-", "a--b", "A", "a_b", "a~b"] {
            assert!(Slug::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn references() {
        let r = NodeRef::parse("write-copy~k3x9a2").unwrap();
        assert_eq!(r.key().as_str(), "k3x9a2");
        assert_eq!(r.to_string(), "write-copy~k3x9a2");
        assert!(matches!(NodeRef::parse("k3x9a2").unwrap(), NodeRef::Key(_)));
        assert!(NodeRef::parse("write-copy~").is_err());
        assert!(NodeRef::parse("~k3x9a2").is_err());
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(json, "\"write-copy~k3x9a2\"");
        let back: NodeRef = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }
}
