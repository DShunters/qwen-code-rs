# Fuzz targets

Parser/decoder fuzz targets using `cargo-fuzz` (excluded from the main
workspace). They run on nightly with libFuzzer:

```bash
cargo +nightly fuzz run sse_decoder -- -max_len=4096 -runs=10000
cargo +nightly fuzz run terminal_sanitize -- -max_len=4096 -runs=10000
cargo +nightly fuzz run frontmatter -- -max_len=4096 -runs=10000
cargo +nightly fuzz run settings_json -- -max_len=4096 -runs=10000
```

Invariants: decoders never panic on arbitrary input; protocol/size limits
fail with typed errors; sanitization output contains no terminal escape
sequences.
