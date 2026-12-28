//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use crate::frame::{self, RESPONSE_HEAD, Request};

/// A response of a PLC.
pub fn response(data: &[u8]) {
    if let Some((head, _)) = data.split_first_chunk::<RESPONSE_HEAD>() {
        let _ = frame::response_length(head);
    }
    let Some((&[low, high, bit], rest)) = data.split_first_chunk::<3>() else {
        return;
    };
    let request = Request {
        code: 0xA8,
        bit: bit & 1 == 1,
        head: 0,
        points: u16::from_le_bytes([low, high]),
    };
    let _ = frame::parse_read(rest, request);
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::response(&vec![fill; len]);
            }
        }
    }
}
