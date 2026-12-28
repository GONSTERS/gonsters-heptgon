//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use crate::frame::{self, Func};

/// Responses over TCP and over a serial line.
pub fn response(data: &[u8]) {
    if let Some((head, _)) = data.split_first_chunk::<7>() {
        let _ = frame::parse_mbap(*head, 1, 1);
    }
    let _ = frame::rtu_pdu(data, 1);
    let Some((&[func, count], pdu)) = data.split_first_chunk::<2>() else {
        return;
    };
    let func = match func % 4 {
        0 => Func::Coils,
        1 => Func::DiscreteInputs,
        2 => Func::HoldingRegisters,
        _ => Func::InputRegisters,
    };
    let _ = frame::parse_pdu(func, u16::from(count), pdu);
    let _ = frame::rtu_rest_len(count, pdu.first().copied());
    // With a correct CRC, so that the path behind the CRC check is reached too.
    let mut framed = [&[1u8], pdu].concat();
    framed.extend_from_slice(&frame::crc16(&framed).to_le_bytes());
    if let Ok(pdu) = frame::rtu_pdu(&framed, 1) {
        let _ = frame::parse_pdu(func, u16::from(count), pdu);
    }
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
