//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use std::collections::HashMap;

use crate::frame;

/// The body of an APDU and the ASDU inside it.
pub fn apdu(data: &[u8]) {
    let mut objects = HashMap::new();
    if let Some(frame::Frame::I(_, asdu)) = frame::parse(data) {
        let _ = frame::parse_asdu(asdu, &mut objects);
    }
    let _ = frame::parse_asdu(data, &mut objects);
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::apdu(&vec![fill; len]);
            }
        }
    }
}
