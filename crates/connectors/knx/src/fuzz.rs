//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use crate::frame;

/// A datagram of a KNX interface, and the same bytes as a telegram and as a description.
pub fn datagram(data: &[u8]) {
    let _ = frame::unpack(data);
    if let Some((_, payload)) = frame::group_value(data) {
        for ty in [
            heptgon_core::value::DataType::Bool,
            heptgon_core::value::DataType::Float32,
            heptgon_core::value::DataType::String,
        ] {
            let _ = crate::reading(&payload, &ty);
        }
    }
    let _ = frame::identity(data);
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn entry_points_take_any_bytes(data in proptest::collection::vec(any::<u8>(), 0..80)) {
            super::datagram(&data);
        }

        #[test]
        fn telegrams_with_any_tail_are_safe(tail in proptest::collection::vec(any::<u8>(), 0..40)) {
            super::datagram(&[&[0x29, 0x00, 0xBC, 0xE0, 0, 0, 8, 1][..], &tail].concat());
        }
    }
}
