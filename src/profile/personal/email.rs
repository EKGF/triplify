//! E-mail addresses, recognized by their form alone.

/// Text that is one e-mail address, `ada@example.org`.
#[derive(Debug, Clone, Copy)]
pub struct EmailAddress;

impl EmailAddress {
    /// The shortest address, `a@b.cd`, and the longest (RFC 5321).
    const LENGTH: std::ops::RangeInclusive<usize> = 6..=254;
    const MAX_LABEL: usize = 63;
    const MAX_LOCAL: usize = 64;

    /// Whether `text` is an address, alone or after a name
    /// (`Ada <ada@example.org>`).
    pub(super) fn is_cell(text: &str) -> bool {
        // Nearly every other cell ends here.
        text.contains('@') &&
            (Self::is(text) || Self::named(text).is_some_and(Self::is))
    }

    /// Whether `text` is exactly one address, with a domain of at least two
    /// labels.
    pub fn is(text: &str) -> bool {
        Self::LENGTH.contains(&text.len()) &&
            text.split_once('@').is_some_and(|(local, domain)| {
                Self::is_local(local) &&
                    Self::is_domain(domain) &&
                    !Self::is_image_scale(domain)
            })
    }

    /// The address between the angle brackets that follow a name. Without a
    /// name it is more likely a message identifier.
    fn named(text: &str) -> Option<&str> {
        let (name, address) = text.strip_suffix('>')?.rsplit_once('<')?;
        (!name.trim().is_empty()).then_some(address)
    }

    /// Dot-separated runs of letters, digits and the symbols RFC 5322 lets
    /// go unquoted.
    fn is_local(local: &str) -> bool {
        local.len() <= Self::MAX_LOCAL &&
            local.split('.').all(|run| {
                !run.is_empty() &&
                    run.chars().all(|c| {
                        c.is_alphanumeric() || "!#$%&'*+/=?^_`{|}~-".contains(c)
                    })
            })
    }

    fn is_domain(domain: &str) -> bool {
        let label = |l: &str| {
            !l.is_empty() &&
                l.len() <= Self::MAX_LABEL &&
                !l.starts_with('-') &&
                !l.ends_with('-') &&
                l.chars().all(|c| c.is_alphanumeric() || c == '-')
        };
        domain.split('.').all(label) &&
            domain.rsplit_once('.').is_some_and(|(_, top)| {
                top.starts_with("xn--") ||
                    (top.chars().nth(1).is_some() &&
                        top.chars().all(char::is_alphabetic))
            })
    }

    /// `icon@2x.png` is a file name, not an address.
    fn is_image_scale(domain: &str) -> bool {
        domain
            .split_once('.')
            .and_then(|(first, _)| first.strip_suffix('x'))
            .is_some_and(|n| n.parse::<u8>().is_ok())
    }
}
