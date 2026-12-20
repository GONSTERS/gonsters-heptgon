//! Read-only proof for the source (FR-M07): the crate cannot build a write or control request.
//!
//! The wire is checked in the other tests (the servers log every function code). This test checks
//! the source: the `Func` enum has exactly the four read variants, and no write function code
//! appears as a literal anywhere in the crate's source.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

fn sources() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .map(|p| (p.display().to_string(), fs::read_to_string(&p).unwrap()))
        .collect()
}

#[test]
fn func_has_only_the_four_read_variants() {
    let frame = &sources()
        .into_iter()
        .find(|(n, _)| n.ends_with("frame.rs"))
        .unwrap()
        .1;
    let start = frame.find("enum Func {").unwrap();
    let body = &frame[start..frame[start..].find('}').unwrap() + start];
    let variants: Vec<&str> = body
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(
        variants,
        [
            "Coils,",
            "DiscreteInputs,",
            "HoldingRegisters,",
            "InputRegisters,"
        ]
    );
}

#[test]
fn no_write_function_code_literal_in_the_source() {
    // Write and control codes: 5, 6, 15, 16, 20 to 24 (file record, mask write, read/write).
    let forbidden = [
        "0x05", "0x06", "0x0f", "0x0F", "0x10", "0x14", "0x15", "0x16", "0x17", "0x18",
    ];
    for (name, text) in sources() {
        // Unit tests may use these numbers as addresses; only the code that ships is checked.
        let shipped = text.split("#[cfg(test)]").next().unwrap_or(&text);
        for (n, line) in shipped.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            for f in forbidden {
                let mut rest = code;
                while let Some(i) = rest.find(f) {
                    // "0x10" inside "0x100" or "0x10ff" is a different number
                    let after = rest[i + f.len()..].chars().next();
                    assert!(
                        after.is_some_and(|c| c.is_ascii_hexdigit()),
                        "{name}:{}: possible write function code {f}: {line}",
                        n + 1
                    );
                    rest = &rest[i + f.len()..];
                }
            }
        }
    }
}

#[test]
fn the_four_codes_are_1_to_4() {
    let frame = &sources()
        .into_iter()
        .find(|(n, _)| n.ends_with("frame.rs"))
        .unwrap()
        .1;
    for code in ["=> 0x01", "=> 0x02", "=> 0x03", "=> 0x04"] {
        assert!(frame.contains(code), "{code}");
    }
}
