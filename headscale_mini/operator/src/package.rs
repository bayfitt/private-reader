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

/// Runtime packaging modes. `binaries(bool)` remains for the legacy staging
/// CLI; new deployment code should use this explicit mode so the single ELF
/// Hermit guest cannot accidentally include the old Linux renderer or the
/// Asterinas broker.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Asterinas,
    HermitSplit,
    AsterinasSingleGuest,
    HermitSingleGuest,
}

const ASTERINAS: &[&str] = &[
    "firecracker",
    "asterinas",
    "mint",
    "reader-operator",
    "reader-runtime",
    "reader-print",
    "reader-hub",
];

const ASTERINAS_SINGLE_GUEST: &[&str] = &[
    "firecracker",
    "asterinas",
    "mint",
    "reader-operator",
    "reader-runtime",
    "reader-print",
    "reader-hub",
    "reader-hermit-link",
];

const HERMIT_SPLIT: &[&str] = &[
    "firecracker",
    "asterinas",
    "mint",
    "reader-operator",
    "reader-runtime",
    "reader-print",
    "reader-hermit-wg-hub",
    "reader-hermit-link",
    "uhyve",
    "ld-linux-x86-64.so.2",
    "libc.so.6",
    "libgcc_s.so.1",
];

const HERMIT_SINGLE_GUEST: &[&str] = &[
    "mint",
    "reader-operator",
    "reader-runtime",
    "reader-hermit",
    "run-hermit-uhyve",
    "uhyve",
    "ld-linux-x86-64.so.2",
    "libc.so.6",
    "libgcc_s.so.1",
];

pub fn binaries_for(mode: Mode) -> impl Iterator<Item = &'static str> {
    let files = match mode {
        Mode::Asterinas => ASTERINAS,
        Mode::HermitSplit => HERMIT_SPLIT,
        Mode::AsterinasSingleGuest => ASTERINAS_SINGLE_GUEST,
        Mode::HermitSingleGuest => HERMIT_SINGLE_GUEST,
    };
    files.iter().copied()
}

pub fn binaries(hermit: bool) -> impl Iterator<Item = &'static str> {
    let data: &[&str] = if hermit { HERMIT } else { &["reader-hub"] };
    BINARIES.iter().chain(data).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(items: impl Iterator<Item = &'static str>) -> Vec<&'static str> {
        items.collect()
    }

    #[test]
    fn explicit_legacy_modes_match_the_existing_bool_api() {
        assert_eq!(
            collect(binaries_for(Mode::Asterinas)),
            collect(binaries(false))
        );
        assert_eq!(
            collect(binaries_for(Mode::HermitSplit)),
            collect(binaries(true))
        );
        let mut expected = collect(binaries(false));
        expected.push("reader-hermit-link");
        assert_eq!(collect(binaries_for(Mode::AsterinasSingleGuest)), expected);
    }

    #[test]
    fn hermit_single_guest_is_one_elf_without_linux_data_plane_helpers() {
        let files = collect(binaries_for(Mode::HermitSingleGuest));
        assert!(files.contains(&"reader-hermit"));
        assert!(files.contains(&"run-hermit-uhyve"));
        assert!(files.contains(&"uhyve"));
        assert!(!files.contains(&"reader-print"));
        assert!(!files.contains(&"reader-hermit-link"));
        assert!(!files.contains(&"reader-hermit-wg-hub"));
        assert!(!files.contains(&"firecracker"));
        assert!(!files.contains(&"asterinas"));
    }
}
