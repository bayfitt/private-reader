//! Integrity pins cover the private execution components as one release.
//! A Linux content process is available only on explicit test/staging packages.
//! The production configuration does not silently switch engines on failure.
pub const BINARIES: &[&str] = &[
    "firecracker",
    "asterinas",
    "mint",
    "reader-operator",
    "reader-runtime",
    "reader-print",
];
pub const HERMIT: &[&str] = &[
    "reader-hermit-wg-hub",
    "reader-hermit-link",
    "uhyve",
    "ld-linux-x86-64.so.2",
    "libc.so.6",
    "libgcc_s.so.1",
];

pub fn binaries(hermit: bool) -> impl Iterator<Item = &'static str> {
    let data: &[&str] = if hermit { HERMIT } else { &["reader-hub"] };
    BINARIES.iter().chain(data).copied()
}
