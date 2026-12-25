{
  description = "One-hub Private Reader control microVM";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs = {nixpkgs, ...}: let
    system = "x86_64-linux";
    pkgs = import nixpkgs { inherit system; };
    toolchain = import ./nix/toolchain.nix {inherit pkgs;};
    cc = pkgs.pkgsStatic.stdenv.cc;
    target = "x86_64-unknown-linux-musl";
    host = "x86_64-unknown-linux-gnu";
    muslStd = pkgs.fetchurl {
      url = "https://static.rust-lang.org/dist/2026-12-01/rust-std-nightly-${target}.tar.xz";
      sha256 = "21dc762cebcb0fe2586746c712c3fb51088bf7684685d9fb12d3c05dc7298705";
    };
    # Keep only compressed, hash-pinned crates in the store. Extract into the sandbox.
    dependencies = builtins.filter (p: p ? source) (builtins.fromTOML (builtins.readFile ./Cargo.lock)).package;
    archive = p: assert p.source == "registry+https://github.com/rust-lang/crates.io-index"; pkgs.fetchurl {
      url = "https://static.crates.io/crates/${p.name}/${p.name}-${p.version}.crate";
      name = "${p.name}-${p.version}.crate";
      sha256 = p.checksum;
    };
    prepare = pkgs.writeShellScript "prepare-reader-cargo" (pkgs.lib.concatMapStringsSep "\n" (p: ''
      tar -xzf ${archive p} -C registry-vendor
      echo '{"files":{},"package":"${p.checksum}"}' > registry-vendor/${p.name}-${p.version}/.cargo-checksum.json
    '') dependencies);
    source = withClients: pkgs.lib.fileset.toSource {
      root = ./.;
      fileset = pkgs.lib.fileset.unions ([
        ./Cargo.toml ./Cargo.lock ./src ./vendor/tor-dirmgr ./vendor/dirs-sys ./peer-wire/Cargo.toml ./peer-wire/src
        ./control-proto/Cargo.toml ./control-proto/src ./reader-kem/Cargo.toml ./reader-kem/src
        ./reader-client/Cargo.toml ./wg-link/Cargo.toml
      ] ++ pkgs.lib.optionals withClients [
        ./reader-client/src ./reader-client/tests ./reader-client/examples
        ./reader-kem/tests ./wg-link/src
      ]);
    };
    firecracker-tools = import ./nix/firecracker-tools.nix { inherit pkgs; };
    # Seed the network policy only with addresses from our locked Arti release.
    fallback = builtins.head (builtins.filter (p: p.name == "tor-dircommon") dependencies);
    relay-seeds = pkgs.runCommand "reader-tor-seeds" {} ''
      mkdir -p "$out"
      tar -xOzf ${archive fallback} "tor-dircommon-${fallback.version}/data/fallback_dirs.rs" \
        | sed -nE 's/^[[:space:]]*"([0-9.]+):([0-9]+)",?[[:space:]]*$/\1 \2/p' \
        | sort -u > "$out/fallback.txt"
      test -s "$out/fallback.txt"
    '';
    kernelRelease = "6.12.121+deb13-amd64";
    kernelDeb = pkgs.fetchurl {
      urls = map (base: base + "/pool/updates/main/l/linux-signed-amd64/linux-image-${kernelRelease}_6.12.121-1_amd64.deb") [
        "https://security.debian.org/debian-security"
        "https://snapshot.debian.org/archive/debian-security/20261213T000000Z"
      ];
      sha256 = "6f8cdb223dd977ec59e38f39e35bd852cc1195c007e4f78e02f2c5bdb2ee788b";
    };
    # Only the kernel and loadable drivers enter the guest. No OS root image.
    kernel = pkgs.runCommand "reader-kernel-${kernelRelease}" {
      nativeBuildInputs = [ pkgs.binutils pkgs.xz pkgs.zstd pkgs.kmod ];
    } ''
      payload=$(ar t ${kernelDeb} | grep '^data.tar')
      ar p ${kernelDeb} "$payload" > "$payload"
      tar -xf "$payload"
      mkdir -p "$out/modules"
      install -m0444 "boot/vmlinuz-${kernelRelease}" "$out/bzImage"
      if test -d usr/lib/modules; then prefix="$PWD/usr"; else prefix="$PWD"; fi
      depmod -b "$prefix" "${kernelRelease}"
      for name in virtio_mmio virtio_blk virtio_net virtio_rng ext4; do
        modprobe --show-depends --dirname "$prefix" --set-version "${kernelRelease}" "$name"
      done | awk '$1 == "insmod" && !seen[$2]++ {print $2}' > order
      test -s order
      echo "${kernelRelease}" > "$out/modules/kernel-release"
      while read -r mod; do
        filename=$(basename "$mod")
        name=''${filename%%.ko*}
        case "$filename" in
          *.ko.xz) xz -dc "$mod" ;;
          *.ko.zst) zstd -dc "$mod" ;;
          *.ko.gz) gzip -dc "$mod" ;;
          *.ko) cat "$mod" ;;
          *) exit 1 ;;
        esac > "$out/modules/$name.ko"
        echo "$name" >> "$out/modules/load-order"
      done < order
    '';
    firecracker-kernel = import ./nix/firecracker-kernel.nix { inherit pkgs kernel; };
    tiny-kernel = import ./nix/tiny-kernel.nix { inherit pkgs; };
    # Verify both native ends and compile the shared messages without an OS.
    workspace = pkgs.stdenv.mkDerivation {
      pname = "reader-transport-tests";
      version = "0.1.0";
      src = source true;
      nativeBuildInputs = [ toolchain ];
      strictDeps = true;
      buildPhase = ''
        export HOME="$TMPDIR" CARGO_HOME="$TMPDIR/cargo" CARGO_INCREMENTAL=0
        export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
        mkdir -p registry-vendor "$CARGO_HOME"
        bash -eu ${prepare}
        cat > "$CARGO_HOME/config.toml" <<EOF
        [source.crates-io]
        replace-with = "local"
        [source.local]
        directory = "$PWD/registry-vendor"
        EOF
        cargo check --offline --frozen -p control-proto -p peer-wire --target x86_64-unknown-none
        cargo test --offline --frozen --workspace
        cargo test --offline --frozen -p headscale_mini --features ts2021
      '';
      installPhase = ''
        mkdir -p "$out"
        echo "Native Rust tests and no_std wire protocol checks passed" > "$out/verified"
      '';
    };
    image = makeImage true;
    # Experimental guest only. Pin both the compressed OSDK artifact and
    # the resulting PVH ELF. The stock guest and deployment stay independent.
    asterinas-init = controller.overrideAttrs (prev: {
      pname = "reader-asterinas-init";
      buildPhase = builtins.replaceStrings ["-p headscale_mini"]
        ["-p headscale_mini --features asterinas"] prev.buildPhase;
    });
    asterinas-image = mkAsterinasImage asterinas-init;
    # Force an independent broker build for the parity gate. The nonce is
    # present only in a disposable copy of this flake during cold checks.
    asterinas-check = mkAsterinasImage (asterinas-init.overrideAttrs {
      READER_REBUILD = if builtins.pathExists ./nix/asterinas-check-id
        then builtins.readFile ./nix/asterinas-check-id else "verify";
    });
    mkAsterinasImage = guestInit:
      assert builtins.hashFile "sha256" ./nix/asterinas-pvh.elf.xz ==
        "a7bdc185ebeb1caef4d8635abe000a1ab7f008bb84fc94ae6c53412ce584faec";
      pkgs.runCommand "reader-asterinas-firecracker" {
        nativeBuildInputs = [ pkgs.python3 pkgs.xz pkgs.binutils ];
      } ''
        mkdir -p root/{dev/pts,etc,proc,run,state,sys,tmp} "$out/bin"
        install -m0555 ${guestInit}/bin/headscale_mini root/init
        echo 'root:x:0:0::/state:/nonexistent' > root/etc/passwd
        echo 'root:x:0:' > root/etc/group
        python3 ${./deploy/mknewc.py} root "$out/initramfs.cpio.gz" --epoch 1700000000
        xz -dc ${./nix/asterinas-pvh.elf.xz} > "$out/vmlinux"
        install -m0555 root/init "$out/bin/headscale_mini"
        for tool in jailer firecracker; do
          install -m0555 ${firecracker-tools}/bin/$tool "$out/bin/$tool"
        done
        cd "$out"
        echo 'a15a125805f6e3c74b49b989de5d883563b55ba83564543cf9c66fa9fd535593  vmlinux' | sha256sum -c
        # OSDK marks the 64-bit ELF as EM_386 for the 32-bit PVH entry.
        readelf -h vmlinux | grep -q 'Class:.*ELF64'
        readelf -n vmlinux | grep -q 'Xen.*0x00000012'
        readelf -h bin/headscale_mini | grep -q 'X86-64'
        sha256sum bin/* vmlinux initramfs.cpio.gz > SHA256SUMS
      '';
    baseline = makeImage false;
    makeImage = minimal: pkgs.runCommand "reader-control-firecracker" {nativeBuildInputs = [ pkgs.python3 ];} ''
      mkdir -p root/{dev/pts,etc,proc,run,state,sys,tmp} "$out"
      install -Dm755 ${controller}/bin/headscale_mini root/init
      # Arti validates the owner of its private state with getpwuid/getgrgid.
      # These records have no password or executable shell.
      echo 'root:x:0:0::/state:/nonexistent' > root/etc/passwd
      echo 'root:x:0:' > root/etc/group
      ${if minimal then ''
        install -Dm0444 ${tiny-kernel}/vmlinux "$out/vmlinux"
        install -Dm0444 ${tiny-kernel}/config "$out/kernel.config"
      '' else ''
        cp -r ${kernel}/modules root/
        install -Dm0444 ${firecracker-kernel}/vmlinux "$out/vmlinux"
      ''}
      install -Dm0555 ${controller}/bin/headscale_mini "$out/bin/headscale_mini"
      for tool in jailer firecracker; do
        install -Dm0555 ${firecracker-tools}/bin/$tool "$out/bin/$tool"
      done
      cp ${relay-seeds}/fallback.txt "$out/fallback.txt"
      python3 ${./deploy/mknewc.py} root "$out/initramfs.cpio.gz" --epoch 1700000000
    '';
    release = pkgs.runCommand "reader-broker-release" {
      nativeBuildInputs = [ pkgs.binutils pkgs.cpio pkgs.python3 ];
    } ''
      test -s ${workspace}/verified
      cp -r ${image} "$out"
      chmod u+w "$out"
      mkdir "$out/deploy"
      ${pkgs.lib.concatMapStringsSep "\n" (filename: ''
        install -m0555 ${./deploy + ("/" + filename)} "$out/deploy/${filename}"
      '') [ "firecracker-config.sh" "firecracker-net.sh" "run-firecracker.sh"
            "make-state.sh" "verify-boot.sh" "tor-allowlist.py" ]}
      cd "$out"
      sha256sum vmlinux initramfs.cpio.gz kernel.config fallback.txt bin/* deploy/* > SHA256SUMS
      bash ${./tests/check-image.sh} "$out"
    '';
    controller = pkgs.stdenv.mkDerivation {
      pname = "headscale_mini";
      version = "0.1.0";
      src = source false;
      # Cargo needs a target for each manifest even for a single package build.
      # Isolate the VM hash from changes to the mobile code.
      postUnpack = ''
        for crate in reader-client wg-link; do
          mkdir -p "$sourceRoot/$crate/src"
          touch "$sourceRoot/$crate/src/lib.rs"
        done
      '';
      nativeBuildInputs = [ toolchain ];
      dontStrip = true;
      dontPatchELF = true;
      strictDeps = true;
      buildPhase = ''
        export HOME="$TMPDIR" CARGO_HOME="$TMPDIR/cargo" CARGO_INCREMENTAL=0
        mkdir -p registry-vendor "$CARGO_HOME" sysroot/lib/rustlib
        tar -xf ${muslStd}
        ln -s "${toolchain}/lib/rustlib/${host}" sysroot/lib/rustlib/
        ln -s "$PWD/rust-std-nightly-${target}/rust-std-${target}/lib/rustlib/${target}" sysroot/lib/rustlib/
        bash -eu ${prepare}
        cat > "$CARGO_HOME/config.toml" <<EOF
        [source.crates-io]
        replace-with = "local"
        [source.local]
        directory = "$PWD/registry-vendor"
        [target.${target}]
        linker = "${cc}/bin/${target}-gcc"
        rustflags = ["--sysroot", "$PWD/sysroot", "--remap-path-prefix=$PWD=/src"]
        EOF
        export CC_x86_64_unknown_linux_musl=${cc}/bin/${target}-gcc
        export AR_x86_64_unknown_linux_musl=${cc}/bin/${target}-ar
        export CARGO_BUILD_JOBS="$NIX_BUILD_CORES"
        cargo build --offline --frozen --release --target ${target} -p headscale_mini
        bin=target/${target}/release/headscale_mini
        readelf -h "$bin" >/dev/null
        if readelf -l "$bin" | grep -q INTERP || readelf -d "$bin" | grep -q NEEDED; then
          echo "unexpected dynamic loader or dependency" >&2
          exit 1
        fi
      '';
      installPhase = ''
        install -Dm755 "$bin" "$out/bin/headscale_mini"
      '';
    };
  in {
    # The historical initrd target needs a separately supplied, pinned ELF.
    # A new checkout builds the broker and the patch-based kernel separately.
    checks.${system} = { inherit workspace; asterinas = asterinas-init; }
      // pkgs.lib.optionalAttrs (builtins.pathExists ./nix/asterinas-pvh.elf.xz) {
        legacy-asterinas = asterinas-check;
      };
    packages.${system} = {
      default = asterinas-init;
      inherit baseline release asterinas-init;
      inherit controller kernel image firecracker-tools firecracker-kernel relay-seeds workspace tiny-kernel;
      sources = pkgs.runCommand "reader-input-check" {} ''
        test -s ${muslStd}
        test -s ${prepare}
        touch "$out"
      '';
    } // pkgs.lib.optionalAttrs (builtins.pathExists ./nix/asterinas-pvh.elf.xz) {
      inherit asterinas-image;
    };
  };
}
