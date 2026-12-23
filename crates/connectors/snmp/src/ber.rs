//! The subset of BER that SNMP uses.

use std::fmt::Write as _;

pub(crate) const INTEGER: u8 = 0x02;
pub(crate) const OCTETS: u8 = 0x04;
pub(crate) const NULL: u8 = 0x05;
pub(crate) const OID: u8 = 0x06;
pub(crate) const SEQUENCE: u8 = 0x30;

/// Tag, length and content.
pub(crate) fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 128 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend(&bytes[skip..]);
    }
    out.extend(content);
    out
}

pub(crate) fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(SEQUENCE, &parts.concat())
}

pub(crate) fn int(v: i64) -> Vec<u8> {
    let bytes = v.to_be_bytes();
    let mut start = 0;
    while start < 7
        && ((bytes[start] == 0 && bytes[start + 1] < 0x80)
            || (bytes[start] == 0xFF && bytes[start + 1] >= 0x80))
    {
        start += 1;
    }
    tlv(INTEGER, &bytes[start..])
}

/// Takes one value off the front: its tag and content.
pub(crate) fn take<'a>(data: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let len = if first < 128 {
        usize::from(first)
    } else {
        let n = usize::from(first & 0x7F);
        if n == 0 || n > 3 {
            return None;
        }
        let bytes = rest.get(..n)?;
        rest = &rest[n..];
        bytes.iter().fold(0, |a, b| a << 8 | usize::from(*b))
    };
    let content = rest.get(..len)?;
    *data = &rest[len..];
    Some((tag, content))
}

/// Takes a value that must have this tag.
pub(crate) fn expect<'a>(data: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    take(data).filter(|(t, _)| *t == tag).map(|(_, c)| c)
}

pub(crate) fn signed(content: &[u8]) -> Option<i64> {
    if content.is_empty() || content.len() > 8 {
        return None;
    }
    let fill = if content[0] & 0x80 != 0 { -1 } else { 0 };
    Some(content.iter().fold(fill, |a, b| a << 8 | i64::from(*b)))
}

/// An unsigned application type, which may carry a leading zero.
pub(crate) fn unsigned(content: &[u8]) -> Option<u64> {
    let trimmed = match content {
        [0, rest @ ..] => rest,
        other => other,
    };
    if content.is_empty() || trimmed.len() > 8 {
        return None;
    }
    Some(trimmed.iter().fold(0, |a, b| a << 8 | u64::from(*b)))
}

pub(crate) fn take_int(data: &mut &[u8]) -> Option<i64> {
    signed(expect(data, INTEGER)?)
}

/// Encodes a dotted object identifier.
pub(crate) fn oid(text: &str) -> Option<Vec<u8>> {
    let parts: Vec<u32> = text
        .trim()
        .trim_start_matches('.')
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [first, second, rest @ ..] = parts.as_slice() else {
        return None;
    };
    if *first > 2 || (*first < 2 && *second >= 40) || parts.len() > 128 {
        return None;
    }
    let mut content = Vec::new();
    for sub in
        std::iter::once(first.checked_mul(40)?.checked_add(*second)?).chain(rest.iter().copied())
    {
        let mut groups = vec![(sub & 0x7F) as u8];
        let mut v = sub >> 7;
        while v > 0 {
            groups.push(0x80 | (v & 0x7F) as u8);
            v >>= 7;
        }
        groups.reverse();
        content.extend(groups);
    }
    Some(content)
}

/// The dotted form of an encoded object identifier.
pub(crate) fn oid_text(content: &[u8]) -> Option<String> {
    let mut subs: Vec<u64> = Vec::new();
    let mut v: u64 = 0;
    for b in content {
        v = v.checked_mul(128)? + u64::from(b & 0x7F);
        if b & 0x80 == 0 {
            subs.push(v);
            v = 0;
        }
    }
    let first = *subs.first()?;
    let head = match first {
        0..40 => format!("0.{first}"),
        40..80 => format!("1.{}", first - 40),
        _ => format!("2.{}", first - 80),
    };
    // Appended in place: an agent chooses the length, so this must stay linear.
    Some(subs[1..].iter().fold(head, |mut a, s| {
        let _ = write!(a, ".{s}");
        a
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_lengths_and_oids_encode() {
        assert_eq!(int(0), [2, 1, 0]);
        assert_eq!(int(128), [2, 2, 0, 128]);
        assert_eq!(int(-1), [2, 1, 0xFF]);
        assert_eq!(tlv(4, &[0; 200])[..3], [4, 0x81, 200]);
        let o = oid("1.3.6.1.4.1.2021.11").unwrap_or_default();
        assert_eq!(o, [0x2B, 6, 1, 4, 1, 0x8F, 0x65, 11]);
        assert_eq!(oid_text(&o).as_deref(), Some("1.3.6.1.4.1.2021.11"));
        assert_eq!(oid("1.40.1"), None);
        assert_eq!(oid("1"), None);
        assert_eq!(oid("1.3.x"), None);
    }
}
