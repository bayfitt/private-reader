# async_executors vendor notes

Source package: async_executors 0.7.0, crates.io package VCS revision
`b7cf3e6483db53897cd046463c0e502b881d5d6c`.

The Hermit build uses the `tokio_io` feature for network I/O. Its local feature
definition enables only `tokio/net`; Tokio's `process` feature has no Hermit
implementation and is not needed by this adapter. The generated manifest,
original manifest, Cargo.yml, and feature documentation are kept in sync.
