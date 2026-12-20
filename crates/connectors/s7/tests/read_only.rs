//! Read-only proof for the source (FR-M07, ADR-0018): the crate cannot build a write, download,
//! upload or PLC control request.
//!
//! The wire is checked in the other tests (the servers log every function code). This test checks
//! the source: `Func` has exactly the two variants, and no function code of a write, upload,
//! download or control request appears as a literal in the code that ships.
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
fn func_has_only_the_two_read_side_variants() {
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
    assert_eq!(variants, ["SetupCommunication,", "ReadVar,"]);
    assert!(frame.contains("Self::SetupCommunication => 240,"));
    assert!(frame.contains("Self::ReadVar => 4,"));
}

#[test]
fn no_write_or_control_function_code_literal_in_the_source() {
    // Write variable 0x05, request download 0x1A, download block 0x1B, end download 0x1C,
    // start upload 0x1D, upload 0x1E, end upload 0x1F, PLC control 0x28, PLC stop 0x29.
    let forbidden = [
        "0x05", "0x1A", "0x1a", "0x1B", "0x1b", "0x1C", "0x1c", "0x1D", "0x1d", "0x1E", "0x1e",
        "0x1F", "0x1f", "0x28", "0x29",
    ];
    for (name, text) in sources() {
        // Unit tests may use these numbers as data; only the code that ships is checked.
        let shipped = text.split("#[cfg(test)]").next().unwrap_or(&text);
        for (n, line) in shipped.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            for f in forbidden {
                let mut rest = code;
                while let Some(i) = rest.find(f) {
                    // "0x28" inside "0x280" is a different number
                    let after = rest[i + f.len()..].chars().next();
                    assert!(
                        after.is_some_and(|c| c.is_ascii_hexdigit()),
                        "{name}:{}: possible write or control function code {f}: {line}",
                        n + 1
                    );
                    rest = &rest[i + f.len()..];
                }
            }
        }
    }
}

#[test]
fn the_only_s7_function_codes_sent_are_in_one_place() {
    // Requests are built from `Func::code`; no other `params` vector starts with a number.
    let frame = &sources()
        .into_iter()
        .find(|(n, _)| n.ends_with("frame.rs"))
        .unwrap()
        .1;
    let shipped = frame.split("#[cfg(test)]").next().unwrap();
    assert_eq!(
        shipped.matches("Func::").count(),
        4,
        "two in code(), two in the request builders"
    );
}
