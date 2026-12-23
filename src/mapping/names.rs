//! Validated names used in a mapping file.

use {
    crate::{iri::ColumnNumber, term::Node},
    iri_rfc3987::Iri,
    serde::Deserialize,
    std::{collections::HashSet, fmt},
};

/// Declares a non-empty string newtype that deserializes with validation.
macro_rules! text_name {
    ($(#[$doc:meta])* $name:ident, $what:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(Box<str>);

        impl $name {
            pub fn as_str(&self) -> &str { &self.0 }
        }

        impl TryFrom<String> for $name {
            type Error = String;

            fn try_from(s: String) -> Result<Self, Self::Error> {
                if s.trim().is_empty() {
                    return Err(format!("{} must not be empty", $what));
                }
                Ok(Self(s.into_boxed_str()))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

text_name!(
    /// The stable identity of the data a mapping describes, independent of
    /// file names and file contents (e.g. `crm`). Keyed row IRIs and
    /// resource IRIs are minted from it.
    LogicalSourceId,
    "source"
);
text_name!(
    /// The stable identity of one table rule within its logical source.
    TableId,
    "table id"
);
text_name!(
    /// A worksheet (view) name, matched exactly against the view label.
    SheetName,
    "sheet"
);
text_name!(
    /// Header text, matched exactly against a column's trimmed header.
    HeaderText,
    "column header"
);
text_name!(
    /// Which minted resources are the same: equal text in the same scope
    /// is one resource.
    ResourceScope,
    "resource scope"
);
text_name!(
    /// A literal prefix to strip from text values.
    Prefix,
    "prefix"
);

/// A column, by its header text or its one-based position. In TOML a
/// string selects by header, an integer by position.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(untagged)]
pub enum ColumnSelector {
    Position(Position),
    Header(HeaderText),
}

/// A one-based column position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "i64")]
pub struct Position(ColumnNumber);

impl Position {
    pub fn column(self) -> ColumnNumber { self.0 }
}

impl TryFrom<i64> for Position {
    type Error = String;

    fn try_from(n: i64) -> Result<Self, Self::Error> {
        u32::try_from(n)
            .ok()
            .filter(|n| *n >= 1)
            .map(|n| Self(ColumnNumber(n)))
            .ok_or_else(|| format!("column position {n} is not one-based"))
    }
}

impl fmt::Display for ColumnSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Position(p) => write!(f, "column {}", p.0.0),
            Self::Header(h) => write!(f, "column {:?}", h.as_str()),
        }
    }
}

/// The IRI namespace of mapped predicates; ends with `/` or `#`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Namespace(Iri<String>);

impl TryFrom<String> for Namespace {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        let iri = Iri::parse_owned(s)
            .map_err(|(e, s)| format!("namespace {s:?} is not an IRI: {e}"))?;
        if !iri.as_str().ends_with(['/', '#']) {
            return Err(format!(
                "namespace {:?} must end with '/' or '#'",
                iri.as_str()
            ));
        }
        Ok(Self(iri))
    }
}

impl std::str::FromStr for Namespace {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_from(s.to_owned())
    }
}

impl Namespace {
    pub fn predicate(&self, local: &PredicateName) -> Node {
        self.0
            .with_suffix(&local.0)
            .expect("ASCII letters, digits, '_' and '-' fit after '/' or '#'")
            .into()
    }
}

/// The local name of a mapped predicate: an ASCII letter or `_`, then
/// letters, digits, `_` or `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct PredicateName(Box<str>);

impl TryFrom<String> for PredicateName {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        let mut chars = s.chars();
        let valid = chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_') &&
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !valid {
            return Err(format!(
                "predicate {s:?} must start with an ASCII letter or '_' and \
                 contain only ASCII letters, digits, '_' and '-'"
            ));
        }
        Ok(Self(s.into_boxed_str()))
    }
}

impl PredicateName {
    /// The lowerCamelCase name of a header: `Customer ID` → `customerId`,
    /// `VAT-number` → `vatNumber`. ASCII letters and digits make words;
    /// everything else separates them. `None` when nothing valid remains
    /// (no letters, or a leading digit): name the predicate explicitly.
    pub fn from_header(header: &str) -> Option<Self> {
        let mut out = String::new();
        let words = header
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty());
        for word in words {
            let word = split_camel(word);
            for part in word {
                let lower = part.to_ascii_lowercase();
                if out.is_empty() {
                    out.push_str(&lower);
                } else {
                    let mut cs = lower.chars();
                    if let Some(first) = cs.next() {
                        out.push(first.to_ascii_uppercase());
                        out.push_str(cs.as_str());
                    }
                }
            }
        }
        Self::try_from(out).ok()
    }

    /// The name of a column whose header gives none, or one that is taken:
    /// `column7`, with `_` appended while that is taken too.
    pub fn of_position(
        column: ColumnNumber,
        taken: &HashSet<PredicateName>,
    ) -> Self {
        let mut name = Self(format!("column{}", column.0).into());
        while taken.contains(&name) {
            name = Self(format!("{name}_").into());
        }
        name
    }

    pub fn as_str(&self) -> &str { &self.0 }

    /// The default resource scope of a column with this predicate.
    pub fn scope(&self) -> ResourceScope { ResourceScope(self.0.clone()) }
}

/// Split `customerID` / `CustomerName` at lower→upper transitions, so an
/// existing camel-case header keeps its words.
fn split_camel(word: &str) -> Vec<&str> {
    let bytes = word.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..bytes.len() {
        if bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_lowercase() {
            parts.push(&word[start..i]);
            start = i;
        }
    }
    parts.push(&word[start..]);
    parts
}

impl fmt::Display for PredicateName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicate_names_from_headers() {
        let name = |h: &str| PredicateName::from_header(h).map(|p| p.0);
        assert_eq!(name("Customer ID").as_deref(), Some("customerId"));
        assert_eq!(name("VAT-number").as_deref(), Some("vatNumber"));
        assert_eq!(
            name("customerName").as_deref(),
            Some("customerName")
        );
        assert_eq!(name("  Name  ").as_deref(), Some("name"));
        assert_eq!(name("Name (EUR)").as_deref(), Some("nameEur"));
        assert_eq!(name("2nd address"), None);
        assert_eq!(name("%%"), None);
    }

    #[test]
    fn explicit_predicate_names_are_validated() {
        assert!(PredicateName::try_from("hasName".to_owned()).is_ok());
        assert!(PredicateName::try_from("has name".to_owned()).is_err());
        assert!(PredicateName::try_from("1x".to_owned()).is_err());
    }

    #[test]
    fn namespaces_end_with_a_separator() {
        assert!(Namespace::try_from("https://ex.org/".to_owned()).is_ok());
        assert!(Namespace::try_from("https://ex.org/x#".to_owned()).is_ok());
        assert!(Namespace::try_from("https://ex.org/x".to_owned()).is_err());
        assert!(Namespace::try_from("not an iri/".to_owned()).is_err());
    }

    #[test]
    fn positions_are_one_based() {
        assert!(Position::try_from(0).is_err());
        assert_eq!(
            Position::try_from(3).unwrap().column(),
            ColumnNumber(3)
        );
    }
}
