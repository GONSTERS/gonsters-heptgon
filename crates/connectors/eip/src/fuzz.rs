//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use heptgon_core::value::DataType;

use crate::frame::{self, HEADER};
use crate::tag;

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

/// Encapsulation header, read replies, symbol lists and typed values from a controller.
pub fn reply(data: &[u8]) {
    if let Some((head, _)) = data.split_first_chunk::<HEADER>() {
        let _ = frame::header(head, 0x6F, 1);
    }
    let _ = frame::parse_symbols(data);
    let Some((&[n, count, bit], rest)) = data.split_first_chunk::<3>() else {
        return;
    };
    let _ = frame::parse_read(rest, usize::from(count % 32));
    let name = if bit < 64 {
        format!("a.{bit}")
    } else {
        "a".to_owned()
    };
    for asked in [ty(n), &DataType::Bool] {
        if let Ok(tag) = tag::parse(&name, asked) {
            let _ = tag::decode(&tag, asked, rest);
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
                super::reply(&vec![fill; len]);
            }
        }
    }
}
