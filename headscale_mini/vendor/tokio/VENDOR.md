# Tokio vendor notes

Source package: Tokio 1.54.2, crates.io package VCS revision
`6eb667dfcfb290b906e40949bb2eccf27a6212fc`.

This note records the local Hermit-target changes:

- Convert Tokio `TcpStream` to `std::net::TcpStream` through Hermit's raw-fd
  traits in `into_std`.
- Implement Hermit's `AsRawFd` and `AsFd` traits for Tokio `TcpStream` so
  downstream socket-ref code can inspect the socket.
- Enable `TcpSocket` raw-fd traits and `TcpListener::into_std` on Hermit, and
  treat Hermit's in-progress nonblocking connect as `WouldBlock` without a
  `libc::EINPROGRESS` dependency.
- Exclude Tokio's child-process API on Hermit. Hermit has no child-process
  backend, and a transitive `process` feature must not compile the Unix/Windows
  implementation modules for this target.
- Exclude the `peek_sender` helpers on Hermit because socket2 does not provide
  that operation on the Hermit target.

Keep these changes scoped to the Hermit target; the non-Hermit implementations
remain the upstream Tokio code. Other local Hermit adaptations in this vendored
copy may be recorded alongside the files they touch.
