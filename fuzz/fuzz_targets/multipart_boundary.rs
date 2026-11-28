#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(content_type) = std::str::from_utf8(data) {
        let _ = fastwa_server::multipart::boundary_of(content_type);
    }
});
