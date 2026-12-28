#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| heptgon_connector_iec104::fuzz::apdu(data));
