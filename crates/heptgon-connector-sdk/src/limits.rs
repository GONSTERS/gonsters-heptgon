//! Limits on what a device or a server can make a connector build.

/// The most values a polled JSON document may hold: about 50 MB once parsed.
pub const MAX_JSON_VALUES: usize = 100_000;

/// `false` if parsing `json` would build more than about `max` values. A parsed value takes many
/// times the room of its text, so the text size alone bounds nothing useful.
#[must_use]
pub fn json_within(json: &[u8], max: usize) -> bool {
    let (mut values, mut in_text, mut escaped) = (0usize, false, false);
    for byte in json {
        if in_text {
            in_text = escaped || *byte != b'"';
            escaped = !escaped && *byte == b'\\';
        } else {
            match byte {
                b'"' => in_text = true,
                b'[' | b'{' | b',' => values += 1,
                _ => {}
            }
        }
        if values > max {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::json_within;

    #[test]
    fn counts_values_and_not_text() {
        assert!(json_within(br#"{"a":[1,2,3],"b":"x"}"#, 10));
        assert!(!json_within(br#"[{},{},{},{},{},{}]"#, 10));
        assert!(!json_within(br#"[1,1,1,1,1,1,1,1,1,1,1,1]"#, 10));
        // Commas and brackets inside a text are not values, also after an escaped quote.
        assert!(json_within(br#"["a\",,,,,,,,,,,,{{{{[[[["]"#, 3));
    }
}
