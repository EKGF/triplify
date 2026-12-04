//! Which text cells mean "no value".
//!
//! In tabular dumps an empty field almost always means NULL, whether or not
//! it was quoted, and so do conventional markers such as `NULL` or `\N`.
//! Such a cell is captured as absent: it produces no `raw:Value` at all,
//! exactly like an empty CSV field. A null stated by the format itself (a
//! Parquet null, a spreadsheet error) is not text and stays a
//! `raw:NullValue`.

use std::{collections::HashSet, path::Path, sync::Arc};

/// Markers that mean NULL unless `--null-markers` replaces them. `NA`, `-`
/// and `None` are deliberately absent: they are common real values (`NA` is
/// Namibia's ISO 3166 code).
const BUILT_IN: &[&str] = &[
    "NULL", "null", "Null", "\\N", "N/A", "n/a", "#N/A", "#NULL!", "NaN",
];

/// The exact, whole-cell texts that are captured as absent. Empty and
/// whitespace-only text always is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NullMarkers(Arc<HashSet<Box<str>>>);

impl Default for NullMarkers {
    fn default() -> Self { Self::new(BUILT_IN.iter().copied()) }
}

impl NullMarkers {
    pub fn new<'a>(markers: impl IntoIterator<Item = &'a str>) -> Self {
        Self(Arc::new(
            markers.into_iter().map(Box::from).collect(),
        ))
    }

    /// Only empty and whitespace-only text.
    pub fn none() -> Self { Self::new([]) }

    /// One marker per line, matched exactly. A line's trailing `\r` is not
    /// part of it and blank lines are ignored; there is no comment syntax,
    /// so `#N/A` is a marker. An empty file leaves only empty text as NULL.
    pub fn from_file(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            anyhow::anyhow!("cannot read null markers {}: {e}", path.display())
        })?;
        Ok(Self::parse(&text))
    }

    fn parse(text: &str) -> Self {
        Self::new(
            text.lines()
                .map(|l| l.strip_suffix('\r').unwrap_or(l))
                .filter(|l| !l.trim().is_empty()),
        )
    }

    /// Whether `text` is captured as no value.
    pub fn is_absent(&self, text: &str) -> bool {
        text.trim().is_empty() || self.0.contains(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_are_always_absent() {
        for markers in [NullMarkers::default(), NullMarkers::none()] {
            assert!(markers.is_absent(""));
            assert!(markers.is_absent(" \t "));
            assert!(!markers.is_absent(" x "));
        }
    }

    #[test]
    fn built_in_markers_match_whole_cells_exactly() {
        let m = NullMarkers::default();
        for t in ["NULL", "null", "\\N", "N/A", "#N/A", "NaN"] {
            assert!(m.is_absent(t), "{t}");
        }
        for t in ["NA", "-", "None", "nULL", " NULL", "NULL value", "0"] {
            assert!(!m.is_absent(t), "{t}");
        }
    }

    #[test]
    fn a_file_replaces_the_built_in_list() {
        let m = NullMarkers::parse("NA\r\n#N/A\n\n  \n-\n");
        assert!(m.is_absent("NA") && m.is_absent("#N/A") && m.is_absent("-"));
        assert!(
            !m.is_absent("NULL"),
            "the built-in list is replaced"
        );
        assert_eq!(NullMarkers::parse(""), NullMarkers::none());
    }
}
