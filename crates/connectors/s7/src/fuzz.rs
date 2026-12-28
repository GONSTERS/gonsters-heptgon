//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use heptgon_core::value::DataType;

use crate::address::{self, Area};
use crate::frame::{self, Item};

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

/// Connection, setup and read responses of a PLC, and the values in them.
pub fn response(data: &[u8]) {
    let _ = frame::parse_connection_confirm(data);
    let _ = frame::parse_setup_response(data, 1);
    let Some((&[n, count], rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let items: Vec<Item> = (0..u32::from(count % 20))
        .map(|i| Item {
            area: Area::Db(1),
            byte: i,
            len: u16::from(n % 32),
        })
        .collect();
    let _ = frame::parse_read_response(rest, 1, &items);
    for text in [
        "DB1.DBX0.3",
        "DB1.DBB0",
        "DB1.DBW0",
        "DB1.DBD0",
        "DB1.DBB0/16",
    ] {
        if let Ok(target) = address::parse(text, ty(n)) {
            let _ = address::decode(&target, rest);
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
                super::response(&vec![fill; len]);
            }
        }
    }
}
