//! The two commands this client builds (`RD` registers, `RCC` contact words) and the reading of
//! their answers. Layout from Panasonic's MEWTOCOL Communication manual (WUME-MEWCP-03).

use crate::address::Area;

/// Most words in one read: the answer must fit one `%` frame of 118 characters.
pub(crate) const MAX_WORDS: u16 = 27;

/// Longest frame with a `%` header.
pub(crate) const MAX_FRAME: usize = 118;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// The PLC answered `!` and a two character error code.
    Refused(String),
    Malformed(String),
}

fn bcc(frame: &[u8]) -> String {
    format!("{:02X}", frame.iter().fold(0, |sum, b| sum ^ b))
}

pub(crate) fn read(station: u8, area: Area, head: u32, count: u16) -> Vec<u8> {
    let last = head + u32::from(count.saturating_sub(1));
    let code = area.code;
    let mut frame = if area.contact {
        format!("%{station:02}#RCC{code}{head:04}{last:04}")
    } else {
        format!("%{station:02}#RD{code}{head:05}{last:05}")
    }
    .into_bytes();
    let check = bcc(&frame);
    frame.extend(check.bytes());
    frame.push(b'\r');
    frame
}

/// One answer frame without its `CR`. A word is four hexadecimal characters, low byte first.
pub(crate) fn parse(
    frame: &[u8],
    station: u8,
    area: Area,
    count: u16,
) -> Result<Vec<u16>, FrameError> {
    let bad = |m: &str| FrameError::Malformed(m.into());
    if !frame.is_ascii() || frame.len() < 8 {
        return Err(bad("the answer is not a MEWTOCOL frame"));
    }
    let (body, check) = frame.split_at(frame.len() - 2);
    if !check.eq_ignore_ascii_case(bcc(body).as_bytes()) {
        return Err(bad("the check code of the answer is wrong"));
    }
    let text = std::str::from_utf8(body).map_err(|_| bad("the answer is not ASCII"))?;
    let rest = text
        .strip_prefix(&format!("%{station:02}"))
        .ok_or_else(|| bad("the answer is from another station"))?;
    if let Some(code) = rest.strip_prefix('!') {
        return Err(FrameError::Refused(code.to_owned()));
    }
    let command = if area.contact { "$RC" } else { "$RD" };
    let data = rest
        .strip_prefix(command)
        .ok_or_else(|| bad("the answer belongs to another command"))?;
    if data.len() != usize::from(count) * 4 || !data.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad(
            "the answer does not hold the words that were asked for",
        ));
    }
    data.as_bytes()
        .chunks(4)
        .map(|w| {
            let w = std::str::from_utf8(w).ok()?;
            u16::from_str_radix(w, 16).ok().map(u16::swap_bytes)
        })
        .collect::<Option<_>>()
        .ok_or_else(|| bad("the answer holds something that is not a word"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::AREAS;
    use proptest::prelude::*;

    fn answer(body: &str) -> Vec<u8> {
        format!("{body}{}", bcc(body.as_bytes())).into_bytes()
    }

    #[test]
    fn requests_and_answers() {
        let dt = AREAS[0];
        let r = AREAS[5];
        // The example of the FP0H manual: DT400 and DT401.
        assert_eq!(read(1, dt, 400, 2), b"%01#RDD004000040154\r");
        assert!(read(12, r, 0, 8).starts_with(b"%12#RCCR00000007"));
        assert_eq!(
            parse(&answer("%01$RD64000080"), 1, dt, 2),
            Ok(vec![100, 0x8000])
        );
        assert_eq!(parse(&answer("%01$RC0100"), 1, r, 1), Ok(vec![1]));
        assert_eq!(
            parse(&answer("%01!61"), 1, dt, 1),
            Err(FrameError::Refused("61".into()))
        );
        for body in ["%02$RD6400", "%01$RC6400", "%01$RD640000", "%01$RD64G0"] {
            assert!(parse(&answer(body), 1, dt, 1).is_err(), "{body}");
        }
        assert!(parse(b"%01$RD640000", 1, dt, 1).is_err(), "wrong BCC");
    }

    proptest! {
        #[test]
        fn random_answers_never_panic(frame in proptest::collection::vec(any::<u8>(), 0..64), count in 0u16..8) {
            let _ = parse(&frame, 1, AREAS[0], count);
        }
    }
}
