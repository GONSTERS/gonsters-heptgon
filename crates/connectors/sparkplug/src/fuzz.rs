//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use heptgon_core::value::DataType;
use heptgon_sparkplug_proto::Payload;

use crate::node::{Node, Point};

/// Birth, data and death payloads of an edge node, in the order the input gives.
pub fn payloads(data: &[u8]) {
    let points = [DataType::Int16, DataType::Float64, DataType::String]
        .into_iter()
        .map(|ty| Point {
            key: (None, "a".to_owned()),
            ty,
        })
        .collect();
    let mut node = Node::new(points);
    let mut rest = data;
    while let Some((&[kind, len], tail)) = rest.split_first_chunk::<2>() {
        let (bytes, tail) = tail.split_at(usize::from(len).min(tail.len()));
        rest = tail;
        let kinds = ["NBIRTH", "NDATA", "NDEATH", "DBIRTH", "DDATA", "DDEATH"];
        let device = (kind & 8 != 0).then_some("d");
        if let Ok(payload) = Payload::from_bytes(bytes) {
            let _ = node.take(kinds[usize::from(kind % 8) % kinds.len()], device, &payload);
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
                super::payloads(&vec![fill; len]);
            }
        }
    }
}
