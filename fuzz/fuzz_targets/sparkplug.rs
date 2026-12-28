#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| heptgon_connector_sparkplug::fuzz::payloads(data));
