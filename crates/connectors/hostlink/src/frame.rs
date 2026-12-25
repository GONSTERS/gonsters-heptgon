//! The one command this client builds (`RDS`, consecutive read) and the reading of its answer.

/// Longest answer: 1000 values of five digits and their separators.
pub(crate) const MAX_LINE: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The PLC answered `E0` to `E9`.
    Refused(u8),
    Malformed(String),
}

/// `number` is the device number as written on the wire.
pub(crate) fn read(device: &str, number: &str, bit: bool, count: u16) -> Vec<u8> {
    let format = if bit { "" } else { ".U" };
    format!("RDS {device}{number}{format} {count}\r").into_bytes()
}

/// One answer line without its end of line. Bit devices give 0 or 1 per point.
pub(crate) fn parse(line: &[u8], bit: bool, count: u16) -> Result<Vec<u16>, FrameError> {
    if let [b'E', code @ b'0'..=b'9'] = line {
        return Err(FrameError::Refused(code - b'0'));
    }
    let bad = |m: &str| FrameError::Malformed(m.into());
    let text = std::str::from_utf8(line).map_err(|_| bad("the answer is not ASCII"))?;
    let values: Vec<u16> = text
        .split_ascii_whitespace()
        .map(|t| {
            t.bytes()
                .all(|c| c.is_ascii_digit())
                .then(|| t.parse::<u16>().ok())
                .flatten()
                .filter(|v| !bit || *v <= 1)
        })
        .collect::<Option<_>>()
        .ok_or_else(|| bad("the answer holds something that is not a value"))?;
    if values.len() != usize::from(count) {
        return Err(FrameError::Malformed(format!(
            "expected {count} values, got {}",
            values.len()
        )));
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn requests_and_answers() {
        assert_eq!(read("DM", "100", false, 2), b"RDS DM100.U 2\r");
        assert_eq!(read("MR", "1201", true, 3), b"RDS MR1201 3\r");
        assert_eq!(parse(b"04662 00000", false, 2), Ok(vec![4662, 0]));
        assert_eq!(parse(b"1 0 1", true, 3), Ok(vec![1, 0, 1]));
        assert_eq!(parse(b"E1", false, 1), Err(FrameError::Refused(1)));
        for (line, bit) in [("2", true), ("65536", false), ("+1", false), ("1 1", false)] {
            assert!(parse(line.as_bytes(), bit, 1).is_err(), "{line}");
        }
    }

    proptest! {
        #[test]
        fn random_answers_never_panic(line in proptest::collection::vec(any::<u8>(), 0..64), count in 0u16..8) {
            let _ = parse(&line, false, count);
        }
    }
}
