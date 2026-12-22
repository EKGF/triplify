//! United States social security numbers, recognized by their form alone.

/// Text that is one US social security number, `219-09-9999`.
#[derive(Debug, Clone, Copy)]
pub(super) struct SocialSecurityNumber;

impl SocialSecurityNumber {
    /// Whether `text` has the dashed form and an area, group and serial
    /// number that can be issued. Nine digits without dashes are never one:
    /// any number could be.
    pub(super) fn is(text: &str) -> bool {
        let &[a, b, c, b'-', d, e, b'-', f, g, h, i] = text.as_bytes() else {
            return false;
        };
        let area = [a, b, c];
        [a, b, c, d, e, f, g, h, i].iter().all(u8::is_ascii_digit) &&
            area != *b"000" &&
            area != *b"666" &&
            a != b'9' &&
            [d, e] != *b"00" &&
            [f, g, h, i] != *b"0000"
    }
}
