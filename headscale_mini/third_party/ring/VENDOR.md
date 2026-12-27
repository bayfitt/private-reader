# Vendored ring

- Upstream crate: `ring` 0.17.14 from crates.io
- Upstream repository: <https://github.com/briansmith/ring>
- Crates.io checksum: `a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7`
- Local change: add the x86_64 ELF assembly target for `target_os = "hermit"`.
  Hermit uses the x86_64 ELF/SysV ABI; ring's Rust x86_64 dispatch otherwise
  references native symbols that the unsupported-target build does not emit.
- Preserve `LICENSE`, `LICENSE-BoringSSL`, and `LICENSE-other-bits` with the
  upstream source.
