//! Literal prefixes stripped from text values.

use super::names::Prefix;

/// The prefixes configured for one column, longest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixSet(Vec<Prefix>);

impl PrefixSet {
    pub fn new(mut prefixes: Vec<Prefix>) -> Self {
        prefixes.sort_by(|a, b| {
            b.as_str()
                .len()
                .cmp(&a.as_str().len())
                .then_with(|| a.cmp(b))
        });
        prefixes.dedup();
        Self(prefixes)
    }

    pub fn is_empty(&self) -> bool { self.0.is_empty() }

    /// `text` without the longest matching prefix, stripped once; `None`
    /// when no prefix matches.
    pub fn strip<'t>(&self, text: &'t str) -> Option<&'t str> {
        self.0.iter().find_map(|p| text.strip_prefix(p.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ps: &[&str]) -> PrefixSet {
        PrefixSet::new(
            ps.iter()
                .map(|p| Prefix::try_from((*p).to_owned()).unwrap())
                .collect(),
        )
    }

    #[test]
    fn the_longest_overlapping_prefix_wins() {
        let s = set(&["Company/", "Company/Europe/"]);
        assert_eq!(s.strip("Company/Europe/Sales"), Some("Sales"));
        assert_eq!(s.strip("Company/Asia/Sales"), Some("Asia/Sales"));
    }

    #[test]
    fn a_prefix_is_stripped_once() {
        let s = set(&["Company/"]);
        assert_eq!(s.strip("Company/Company/X"), Some("Company/X"));
    }

    #[test]
    fn non_matching_values_are_not_normalized() {
        let s = set(&["Company/"]);
        assert_eq!(s.strip("company/x"), None);
        assert_eq!(s.strip("Other/Company/x"), None);
    }
}
