#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| heptgon_connector_bacnet::fuzz::datagram(data));
