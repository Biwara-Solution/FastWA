#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| fastwa_fuzz::decode_json::<fastwa_server::dead_letters::ReplayIn>(data));
