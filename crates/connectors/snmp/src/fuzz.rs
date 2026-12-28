//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use heptgon_core::value::DataType;

use crate::AuthProtocol;
use crate::usm::{self, Keys};
use crate::{ber, pdu};

/// A message of an agent: USM envelope, PDU and values.
pub fn message(data: &[u8]) {
    let _ = usm::unwrap(data, None);
    let keys = Keys {
        protocol: AuthProtocol::Sha256,
        auth: vec![1; 32],
        privacy: Some(vec![2; 32]),
    };
    let _ = usm::unwrap(data, Some(&keys));
    let _ = pdu::parse(data);
    let _ = ber::oid_text(data);
    let mut rest = data;
    while let Some((tag, content)) = ber::take(&mut rest) {
        for asked in [
            &DataType::Int64,
            &DataType::UInt64,
            &DataType::String,
            &DataType::Bytes,
        ] {
            let _ = pdu::decode(tag, content, asked);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::message(&vec![fill; len]);
            }
        }
    }
}
