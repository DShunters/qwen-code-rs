#![no_main]

use libfuzzer_sys::fuzz_target;
use qwen_types::terminal::sanitize_terminal_text;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let out = sanitize_terminal_text(text);
        let _ = out.len();
    }
});
