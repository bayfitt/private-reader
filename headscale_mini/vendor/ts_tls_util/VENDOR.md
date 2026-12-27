# Tailscale TLS utility

The source is ts_tls_util 0.7.1 from Tailscale's Rust repository at
a2a56c41b1db72d50d59d71d35c6669ff9639d14, with its BSD-3-Clause license.

Reader selects its existing Rustls ring provider in Cargo and at TLS setup.
The configuration retains upstream's default protocol versions, certificate
store and hostname verification. The optional test verifier uses the same
provider. The production build leaves the upstream insecure-test feature disabled.
