//! Which cells mean "no value".
//!
//! In data dumps a null, an empty field and a conventional marker such as
//! `NULL` or `\N` almost always mean the same: there is no value, whether
//! the format can state a null (JSON `null`, a Parquet or SQL null) or not
//! (CSV). By default every one of them is captured as absent: it produces no
//! `raw:Value` and no `raw:NullValue`, exactly like an empty CSV field. A
//! spreadsheet error such as `#DIV/0!` is not missing data but a failed
//! calculation, and stays a `raw:NullValue` with its error text.
//!
//! `--keep-nulls` switches this off: empty text and markers are kept as
//! text, and a format's nulls are `raw:NullValue`s.

use std::{collections::HashSet, path::Path, sync::Arc};

/// Markers that mean NULL unless `--null-markers` replaces them. `NA`, `-`
/// and `None` are deliberately absent: they are common real values (`NA` is
/// Namibia's ISO 3166 code).
const BUILT_IN: &[&str] = &[
    "NULL", "null", "Null", "\\N", "N/A", "n/a", "#N/A", "#NULL!", "NaN",
];

/// How large a `--null-markers` file may be.
const MAX_FILE_BYTES: usize = 16 << 20;

/// The exact, whole-cell texts that are captured as absent, besides empty
/// and whitespace-only text and a format's nulls; or, with
/// [`NullMarkers::keep_all`], nothing at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NullMarkers {
    markers: Arc<Markers>,
    keep:    bool,
}

/// The marker texts. Few cells start like one, and only those are looked up.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Markers {
    texts:  HashSet<Box<str>>,
    /// Whether a marker starts with this byte.
    starts: [bool; 256],
}

impl Markers {
    fn new<'a>(markers: impl IntoIterator<Item = &'a str>) -> Self {
        let texts: HashSet<Box<str>> =
            markers.into_iter().map(Box::from).collect();
        let mut starts = [false; 256];
        for text in &texts {
            if let Some(&first) = text.as_bytes().first() {
                starts[usize::from(first)] = true;
            }
        }
        Self { texts, starts }
    }

    fn contains(&self, text: &str) -> bool {
        text.as_bytes()
            .first()
            .is_some_and(|&first| self.starts[usize::from(first)]) &&
            self.texts.contains(text)
    }
}

impl Default for NullMarkers {
    fn default() -> Self { Self::new(BUILT_IN.iter().copied()) }
}

impl NullMarkers {
    pub fn new<'a>(markers: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            markers: Arc::new(Markers::new(markers)),
            keep:    false,
        }
    }

    /// Only empty and whitespace-only text.
    pub fn none() -> Self { Self::new([]) }

    /// One marker per line, matched exactly. A line's trailing `\r` is not
    /// part of it and blank lines are ignored; there is no comment syntax,
    /// so `#N/A` is a marker. An empty file leaves only empty text as NULL.
    pub async fn from_file(path: &Path) -> anyhow::Result<Self> {
        let text = async_fs_io::read_string_bounded(path, MAX_FILE_BYTES)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "cannot read null markers {}: {e}",
                    path.display()
                )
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

    /// Keep everything: empty text and markers stay text, and a format's
    /// nulls are `raw:NullValue`s (`--keep-nulls`).
    pub fn keep_all() -> Self { Self { keep: true, ..Self::none() } }

    /// Whether `text` is captured as no value.
    pub fn is_absent(&self, text: &str) -> bool {
        !self.keep &&
            (text.chars().all(char::is_whitespace) ||
                self.markers.contains(text))
    }

    /// Whether `cell` is captured as no value: null-looking text, or a null
    /// the format states (no source text). A spreadsheet error, which
    /// carries its text, is a value.
    pub fn drops(&self, cell: &crate::emit::CellValue) -> bool {
        use crate::emit::CellValue;
        match cell {
            CellValue::Text(t) => self.is_absent(t),
            CellValue::Null { source_text: None } => !self.keep,
            _ => false,
        }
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
