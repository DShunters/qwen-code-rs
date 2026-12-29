# Supply chain policy

- `Cargo.lock` is committed and every CI build uses `--locked`.
- Every new or updated dependency requires `cargo-audit` and `cargo-deny`
  (advisories/bans/licenses/sources) to pass.
- Current baseline (2026-12-29): `cargo audit` reports no vulnerabilities and
  `cargo deny check` passes advisories/bans/licenses/sources. `chrono` was
  replaced with `time` 0.3.55 (`RUSTSEC-2026-0543`, unmaintained; MSRV bumped
  to Rust 1.88 to pick up the patched `time` release). Remaining cargo-deny
  warnings are duplicate transitive versions (`base64`, `getrandom`, `syn`,
  `windows-link`, `windows-sys`) and unused allowlist entries, not denials.
  The rich TUI crates (`ratatui` 0.30.2, `crossterm` 0.29.0,
  `futures-util`, `unicode-width`) are pinned and pass both gates; no `unsafe`
  is introduced in workspace code.
- Maintain `cargo-vet` audits in this directory once the dependency baseline is
  established (`cargo vet init`, then `cargo vet certify`/import trusted
  registries). Exceptions must be documented with rationale and an expiry date.
- Release artifacts must ship with a CycloneDX SBOM and SLSA provenance; sign
  checksums and binaries (Sigstore/cosign or minisign) and verify signatures in
  installers.
- `build.rs` and proc-macro dependencies are reviewed like executed code and
  must not perform network or unexpected filesystem access at build time.
