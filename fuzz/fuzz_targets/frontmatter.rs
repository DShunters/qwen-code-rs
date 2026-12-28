#![no_main]

use libfuzzer_sys::fuzz_target;
use qwen_resource::parse_frontmatter;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = parse_frontmatter(text);
    }
});
