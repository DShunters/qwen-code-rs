#![no_main]

use libfuzzer_sys::fuzz_target;
use qwen_protocol::SseDecoder;

fuzz_target!(|data: &[u8]| {
    let mut decoder = SseDecoder::default();
    let _ = decoder.push(data);
});
