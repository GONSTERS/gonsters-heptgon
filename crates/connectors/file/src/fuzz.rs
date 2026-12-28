//! Entry points for coverage-guided fuzzing (ADR-0048). Not part of the product.

use heptgon_core::value::DataType;

use crate::source::Content;
use crate::values;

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

/// A line of a CSV file and a JSON document, as other programs write them.
pub fn text(data: &[u8]) {
    let Some((&n, rest)) = data.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(rest) else {
        return;
    };
    let _ = values::fields(text);
    if let Some(cells) = values::fields(text) {
        let row = cells.into_iter().map(|c| ("v".to_owned(), c)).collect();
        let _ = Content::Csv(row).reading("v", ty(n), None);
    }
    if let Ok(document) = serde_json::from_str(text) {
        let _ = Content::Json(document).reading("/a", ty(n), None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn entry_points_take_any_bytes() {
        // Keeps the fuzz entry points building and running under the stable toolchain.
        for fill in [0u8, 1, 2, 4, 0x30, 0x68, 0x7F, 0x80, 0xFF] {
            for len in [0usize, 1, 2, 5, 16, 64, 300] {
                super::text(&vec![fill; len]);
            }
        }
    }
}
