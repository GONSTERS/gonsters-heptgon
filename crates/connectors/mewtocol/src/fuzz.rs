//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use crate::address::AREAS;
use crate::frame;

/// A response line of a PLC.
pub fn line(data: &[u8]) {
    let Some((&[count, area], rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let area = AREAS[usize::from(area) % AREAS.len()];
    let _ = frame::parse(rest, 1, area, u16::from(count));
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::line(&vec![fill; len]);
            }
        }
    }
}
