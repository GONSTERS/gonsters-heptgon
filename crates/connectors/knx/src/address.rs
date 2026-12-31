//! Group addresses: `main/middle/sub`, `main/sub` or the number itself.

/// The 16-bit group address. `None` for `0/0/0`, which is the broadcast, and for anything else
/// that is not an address.
pub(crate) fn group(text: &str) -> Option<u16> {
    let parts: Vec<&str> = text.trim().split('/').collect();
    let number = |part: &str, max: u16| {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u16>().ok().filter(|n| *n <= max))
            .flatten()
    };
    let address = match parts.as_slice() {
        [main, middle, sub] => {
            (number(main, 31)? << 11) | (number(middle, 7)? << 8) | number(sub, 255)?
        }
        [main, sub] => (number(main, 31)? << 11) | number(sub, 2047)?,
        [one] => number(one, u16::MAX)?,
        _ => return None,
    };
    (address != 0).then_some(address)
}
