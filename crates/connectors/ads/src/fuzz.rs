//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use heptgon_core::value::DataType;

use crate::frame::{self, HEADER, Symbol};

const TYPES: [DataType; 13] = [
    DataType::Bool,
    DataType::Int8,
    DataType::Int16,
    DataType::Int32,
    DataType::Int64,
    DataType::UInt8,
    DataType::UInt16,
    DataType::UInt32,
    DataType::UInt64,
    DataType::Float32,
    DataType::Float64,
    DataType::String,
    DataType::Bytes,
];

fn ty(n: u8) -> &'static DataType {
    &TYPES[usize::from(n) % TYPES.len()]
}

/// Every parser of a reply from the PLC.
pub fn reply(data: &[u8]) {
    if let Some((head, rest)) = data.split_first_chunk::<HEADER>() {
        let _ = frame::header(head, 1, 2, 4096);
        let _ = frame::result(head, rest);
    }
    let _ = frame::parse_upload(data);
    if let Ok(symbol) = frame::parse_symbol(data) {
        let _ = frame::point_type(symbol.kind);
    }
    let Some((&[n, kind, count], rest)) = data.split_first_chunk::<3>() else {
        return;
    };
    let symbols: Vec<Symbol> = (0..u32::from(count % 8))
        .map(|i| Symbol {
            group: 0,
            offset: i,
            size: u32::from(n),
            kind: u32::from(kind),
        })
        .collect();
    let _ = frame::parse_sum(rest, &symbols);
    let _ = frame::decode(u32::from(kind), ty(n), rest);
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::reply(&vec![fill; len]);
            }
        }
    }
}
