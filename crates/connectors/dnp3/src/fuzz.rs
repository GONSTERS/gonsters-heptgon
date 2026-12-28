//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use std::collections::HashMap;

use crate::{app, frame};

/// Link header, block CRCs and application objects from an outstation.
pub fn outstation(data: &[u8]) {
    if let Some((head, _)) = data.split_first_chunk::<{ frame::HEADER }>() {
        let _ = frame::header(head);
    }
    let _ = frame::user_data(data);
    let mut points = HashMap::new();
    let _ = app::parse_objects(data, &mut points);
    for point in points.values() {
        let _ = app::quality(point.flags);
    }
    // A frame with correct CRCs, so that the path behind the CRC check is reached too.
    let framed = frame::frame(0x44, 1, 2, &data[..data.len().min(250)]);
    if let Some((head, body)) = framed.split_first_chunk::<{ frame::HEADER }>() {
        let _ = frame::header(head);
        let _ = frame::user_data(body);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::outstation(&vec![fill; len]);
            }
        }
    }
}
