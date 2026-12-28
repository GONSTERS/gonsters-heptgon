//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use crate::frame::{self, Request};

/// A response of a PLC, over UDP or TCP.
pub fn response(data: &[u8]) {
    if let Some((head, _)) = data.split_first_chunk::<16>() {
        let _ = frame::tcp_header(head);
    }
    let Some((&[low, high, bits], rest)) = data.split_first_chunk::<3>() else {
        return;
    };
    let request = Request {
        area: 0x82,
        word: 0,
        bit: 0,
        count: u16::from_le_bytes([low, high]),
        bits: bits & 1 == 1,
    };
    let _ = frame::parse_read(rest, 1, request);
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
