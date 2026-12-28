#![no_main]

use libfuzzer_sys::fuzz_target;
use qwen_config::Settings;

fuzz_target!(|data: &[u8]| {
    let _ = serde_json::from_slice::<Settings>(data);
});
