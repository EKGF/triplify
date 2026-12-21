//! Exact checks for personal data in what triplify writes about a run: the
//! paths and repository URLs it records, never the captured data.
//!
//! Only these are recognized, without guessing:
//!
//! - a local account name: a path below `/Users/<x>` (macOS), `/home/<x>`
//!   (Linux) or `<drive>:\Users\<x>` (Windows);
//! - this machine's host name, as a whole path segment or URL host label;
//! - an e-mail address, as a whole path segment or URL user part;
//! - a credential in a URL: a user or password before `@`, or a query parameter
//!   named like a token.

use std::{fmt, ops::BitOr, path::Component};

/// A kind of personal data. Findings name the kind, never the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonalDataKind {
    AccountName,
    HostName,
    EmailAddress,
    Credential,
}

impl PersonalDataKind {
    const ALL: [Self; 4] = [
        Self::AccountName,
        Self::HostName,
        Self::EmailAddress,
        Self::Credential,
    ];

    fn bit(self) -> u8 {
        match self {
            Self::AccountName => 1,
            Self::HostName => 2,
            Self::EmailAddress => 4,
            Self::Credential => 8,
        }
    }

    /// What the finding's message says was found.
    pub fn description(self) -> &'static str {
        match self {
            Self::AccountName => "a local account name in a path",
            Self::HostName => "the name of this machine",
            Self::EmailAddress => "an e-mail address",
            Self::Credential => "a credential in a URL",
        }
    }
}

impl fmt::Display for PersonalDataKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.description())
    }
}

/// The kinds found in one value: a byte, so a run can keep one per source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PersonalData(u8);

impl PersonalData {
    pub fn is_empty(self) -> bool { self.0 == 0 }

    fn with(self, kind: PersonalDataKind) -> Self { Self(self.0 | kind.bit()) }

    pub fn kinds(self) -> impl Iterator<Item = PersonalDataKind> {
        PersonalDataKind::ALL
            .into_iter()
            .filter(move |k| self.0 & k.bit() != 0)
    }
}

impl BitOr for PersonalData {
    type Output = Self;

    fn bitor(self, other: Self) -> Self { Self(self.0 | other.0) }
}

/// This machine's host name, without its domain, lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostName(Option<Box<str>>);

impl HostName {
    /// The name the operating system reports; none if it reports none.
    pub fn current() -> Self {
        Self::new(&gethostname::gethostname().to_string_lossy())
    }

    pub fn new(name: &str) -> Self {
        let short = name.split('.').next().unwrap_or_default();
        Self(
            (!short.is_empty() && short != "localhost")
                .then(|| short.to_ascii_lowercase().into()),
        )
    }

    /// Whether `label` is the host name, or it followed by a domain.
    fn is(&self, label: &str) -> bool {
        self.0.as_deref().is_some_and(|host| {
            let first = label.split('.').next().unwrap_or_default();
            first.eq_ignore_ascii_case(host)
        })
    }
}

/// Finds personal data in paths and URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalDataDetector {
    host: HostName,
}

impl PersonalDataDetector {
    pub fn new(host: HostName) -> Self { Self { host } }

    /// The kinds in a local path.
    pub fn in_path(&self, path: &std::path::Path) -> PersonalData {
        let segments: Vec<String> = path // bounded: one path's components
            .components()
            .filter_map(|c| {
                match c {
                    Component::Normal(s) => {
                        Some(s.to_string_lossy().into_owned())
                    },
                    _ => None,
                }
            })
            .collect();
        let mut found = self.in_segments(&segments);
        if Self::has_account(&segments) {
            found = found.with(PersonalDataKind::AccountName);
        }
        found
    }

    /// The kinds in URL or path text, such as a Git remote.
    pub fn in_text(&self, text: &str) -> PersonalData {
        let (before_query, query) = text.split_once('?').unwrap_or((text, ""));
        let mut found = PersonalData::default();
        if query.split('&').any(Self::is_token_parameter) {
            found = found.with(PersonalDataKind::Credential);
        }
        let path = match before_query.split_once("://") {
            Some((_, rest)) => {
                let (authority, path) =
                    rest.split_once('/').unwrap_or((rest, ""));
                let host = match authority.rsplit_once('@') {
                    Some((user, host)) => {
                        found = found.with(
                            if Self::is_email(user) {
                                PersonalDataKind::EmailAddress
                            } else {
                                PersonalDataKind::Credential
                            },
                        );
                        host
                    },
                    None => authority,
                };
                found = found | self.in_segments(&[host.to_owned()]);
                path
            },
            None => before_query,
        };
        let decoded =
            percent_encoding::percent_decode_str(path).decode_utf8_lossy();
        let segments: Vec<String> = decoded // bounded: one URL's segments
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        found = found | self.in_segments(&segments);
        if Self::has_account(&segments) {
            found = found.with(PersonalDataKind::AccountName);
        }
        found
    }

    fn in_segments(&self, segments: &[String]) -> PersonalData {
        let mut found = PersonalData::default();
        for s in segments {
            if self.host.is(s) {
                found = found.with(PersonalDataKind::HostName);
            }
            if Self::is_email(s) {
                found = found.with(PersonalDataKind::EmailAddress);
            }
        }
        found
    }

    /// `Users/<x>` or `home/<x>` at the root, after an optional drive.
    fn has_account(segments: &[String]) -> bool {
        let start =
            usize::from(segments.first().is_some_and(|s| Self::is_drive(s)));
        match segments.get(start..start + 2) {
            Some([dir, name]) => {
                let dir = dir.as_str();
                let windows = start == 1 && dir.eq_ignore_ascii_case("users");
                (windows || dir == "Users" || dir == "home") &&
                    !matches!(name.as_str(), "" | "Shared" | "Public")
            },
            _ => false,
        }
    }

    fn is_drive(segment: &str) -> bool {
        let b = segment.as_bytes();
        b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
    }

    /// `local@domain.tld`: one `@`, a non-empty local part, and a domain of
    /// at least two labels of letters, digits and hyphens.
    fn is_email(text: &str) -> bool {
        let Some((local, domain)) = text.split_once('@') else {
            return false
        };
        let local_ok = !local.is_empty() &&
            local
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._%+-".contains(c));
        let labels: Vec<&str> = domain.split('.').collect(); // bounded: labels
        local_ok &&
            labels.len() >= 2 &&
            labels.iter().all(|l| {
                !l.is_empty() &&
                    l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            }) &&
            labels.last().is_some_and(|tld| {
                tld.chars().all(|c| c.is_ascii_alphabetic())
            })
    }

    fn is_token_parameter(param: &str) -> bool {
        const NAMES: [&str; 9] = [
            "token",
            "access_token",
            "private_token",
            "auth",
            "password",
            "passwd",
            "secret",
            "key",
            "sig",
        ];
        let name = param.split('=').next().unwrap_or_default();
        NAMES.iter().any(|n| name.eq_ignore_ascii_case(n))
    }
}

mod disclosures;

pub use disclosures::{Disclosures, NO_PERSONAL_DATA};

#[cfg(test)]
mod tests;
