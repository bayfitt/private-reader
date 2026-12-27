# Hermit Reader backend

The default `reader-hermit-full` package builds one x86-64 Hermit guest with
the `headscale_mini` broker, browser HTTP service, in-process PDF renderer,
direct WireGuard, Arti, Nostr and optional DERP code. `reader-hermit-http` is
the HTTP-only compatibility binary. Both are built on Debian with the
repository's locked Nix inputs, pinned Rust nightly, and pinned Hermit kernel.
Browser HTTPS currently comes
from Tailscale Serve on Debian; the guest's browser listener is HTTP. This
guide builds an artifact; it does not deploy it or cut traffic over from
Asterinas.

## Build on Debian

From the repository root, build the full-network image. `--no-link` avoids
creating a `result` symlink inside the checkout; Nix prints the immutable
artifact path on success.

```sh
nix build --no-link --print-out-paths path:.#reader-hermit-full
```

To build the compatibility image instead:

```sh
nix build --no-link --print-out-paths path:.#reader-hermit-http
```

The image source is assembled from the checked-in source fileset and lockfiles.
The Hermit kernel revision and Rust toolchain archive hashes are pinned in
`default.nix` and `toolchain.nix`. The full build compiles Arti with in-memory
redb storage; the snapshot exporter and operator database run on Debian with
Turso. Keep site keys, user library data, state disks and signing files outside
the checkout.

## Smoke scope and remaining gates

The disposable test harness is at `headscale_mini/tests/hermit_e2e/run.py`.
Run its harness safety tests from the test directory:

```sh
cd headscale_mini/tests/hermit_e2e
python3 -B -m unittest -v test_run.py
```

The isolated guest smoke requires a pinned read-only Reader snapshot, fresh
throwaway lab identities, the built full-network guest, a host admin binary
with `arti-probe`, a mint binary, and Uhyve. It runs in a private network
namespace without a default route. It refuses to overwrite an existing result
directory. Review the flags first:

```sh
python3 run.py --help
```

Set these variables to the exact disposable test inputs, then run from the
test directory. `RESULT_DIR` must be new and outside the repository.

```sh
: "${GUEST:?set to the built reader-hermit-full ELF}"
: "${ADMIN:?set to the host headscale_mini binary with arti-probe}"
: "${MINT:?set to the host reader-android mint binary}"
: "${UHYVE:?set to the Uhyve executable}"
: "${SNAPSHOT:?set to a read-only pinned Reader snapshot}"
: "${MANIFEST_SHA256:?set to the pinned snapshot manifest SHA-256}"
: "${RESULT_DIR:?set to a new private result directory outside the checkout}"
python3 run.py \
  --guest "$GUEST" \
  --runner ../../../reader-hermit-pilot/deploy/uhyve/run.sh \
  --admin "$ADMIN" \
  --mint "$MINT" \
  --uhyve "$UHYVE" \
  --snapshot "$SNAPSHOT" \
  --manifest-sha256 "$MANIFEST_SHA256" \
  --result-dir "$RESULT_DIR" \
  --ack-lab I_CONFIRM_DISPOSABLE_ISOLATED_LAB
```

The HTTP smoke exercises guest boot, the PWA shell, session exchange, browser
invite replay rejection, authenticated pinned-library reads and anonymous
print-route rejection. It does not prove secure-cookie behavior in a real
browser, guest seccomp, Android enrollment/invite replay/revocation, restart
durability, WireGuard IPv4/IPv6, Nostr recovery, DERP, Tor, uncached passage
parity, PDF layout parity, fault recovery, Android emulator behavior, physical
ARM64 behavior or performance. A smoke pass is not production acceptance;
record results against the exact guest hash and snapshot manifest hash.

The current PWA print action opens the browser's print dialog. The server-side
`/api/print/v1/render` route is authenticated, but its request does not carry
the PWA's selected commentary. Do not claim the server PDF path preserves
page-bottom commentary until the request and layout contract is versioned and
verified end to end. The browser print layout keeps commentary at the page
bottom and hides controls through print styles.

## Compatibility and cutover boundary

The `asterinas` Cargo feature remains an alias for `full-network` for existing
hosted launch workflows. This package does not change the running Asterinas
service, its database, its relay routes, or its traffic. Keep the existing
endpoint live while the Hermit image is tested in a separate disposable lab.
Cutover requires the outstanding gates above, a verified durable state and
key-handling plan, and an operator runbook for rollback. The image build by
itself is not a production deployment.

Tailscale Serve supplies the current tailnet HTTPS front end outside the guest.
Moving TLS termination into Hermit would need a separate implementation and
guest certificate/key lifecycle; that behavior is not supplied by this image.
