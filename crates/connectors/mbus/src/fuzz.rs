//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use crate::frame;

/// A frame from a meter and the data records in it.
pub fn telegram(data: &[u8]) {
    let _ = frame::frame_len(data);
    if let Some((_, ci, records)) = frame::response(data) {
        let _ = frame::meter(ci, records);
    }
    if let Some((ci, records)) = data.split_first() {
        let _ = frame::meter(*ci, records);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::telegram(&vec![fill; len]);
            }
        }
    }
}
