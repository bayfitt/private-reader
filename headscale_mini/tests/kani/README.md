# Bounded Kani proofs

> Historical lab report. Raw captures and deployment artifacts are private. The [release checks](../../../docs/verification.md) identify which tests were repeated for this version.

This standalone Kani crate includes the production slot and reader KEM modules. Its harnesses cover:

- Exact encoding of the production 60-byte commit prefix against a fixed fixture, plus parser acceptance and field extraction for that fixture.
- Rejection of zero sequence, zero payload length, oversized payload length, and a one-bit checksum mutation. This is not a proof that every possible bit mutation is rejected.
- The CRC-32 standard check value for `123456789`.
- Equivalence of the fixed eight-step CRC byte update to the original bit loop for every `u32` state and `u8` input.
- The production two-slot recovery selector for symbolic blank/valid states and arbitrary nonzero sequence numbers, including blank, corrupt, newest-slot, and equal-generation ambiguity outcomes.
- The production suffix bounds for the two X-Wing messages and the sealed disk lease, for all symbolic frame lengths up to one byte above `MAX_FRAME`.
- The two-part `RVP1` extension with symbolic total and inner lengths. The check covers the split boundaries and rejects truncated or oversized signed sections.
- The path claim nonce match and expiry comparison for arbitrary 64-bit clock values and a fixed, syntactically valid set of addresses.

These are local bounds and state-selection proofs. They do not prove SHA-256, X-Wing, ML-KEM, X25519, signature, or AEAD implementations, and they do not model file I/O or hostile rollback.

Run with the local Kani 0.68 toolchain and an isolated target directory:

```sh
PATH="$KANI_ROOT/kt/bin:$PATH" \
KANI_HOME="$KANI_ROOT/kani" \
RUSTUP_HOME="$KANI_ROOT/rustup-kani" \
RUSTUP_TOOLCHAIN=stable \
CARGO_NET_OFFLINE=true \
CARGO_BUILD_JOBS=2 \
CARGO_PROFILE_DEV_DEBUG=0 \
CARGO_TARGET_DIR="$KANI_ROOT/kem417" \
TMPDIR="${TMPDIR:-/tmp}" \
cargo kani --manifest-path tests/kani/Cargo.toml --output-format terse -j 4
```

The warm run on 14 December 2026 used four Kani workers with CaDiCaL. All nine harnesses passed in 12.690 seconds including the new cache case. See the Kani log and resource report. The harnesses check slice dimensions for the 24-byte nonce, 32-byte encrypted PSK and 16-byte tag without invoking the cipher.

The later two-sided rendezvous run added the two signed route checks above. Kani 0.68.0 and CBMC 6.11.0 verified all 11 harnesses with two workers in 25.44 seconds. The measured maximum child RSS was 629,380 KiB. This covers the framed input and claim expiry logic. The network tests exercise reachability separately.
