{ pkgs, crane, src }:

let
  toolchain = import ./toolchain.nix { inherit pkgs; };
  craneLib = crane.mkLib pkgs;
  stdLock = ../rust-std-2026-12-01.Cargo.lock;
  kernelSource = pkgs.fetchzip {
    url = "https://codeload.github.com/hermit-os/kernel/tar.gz/2d4d271db7eb1785efae6ee656f0c947ebf29916";
    extension = "tar.gz";
    hash = "sha256-xA9zylODAGKJvnVh3TnpmcuUEreL02oQEVS8ez+vuVQ=";
  };
  kernelVendor = craneLib.vendorMultipleCargoDeps {
    cargoLockList = [
      "${kernelSource}/Cargo.lock"
      "${kernelSource}/crates/hermit-builtins/Cargo.lock"
      stdLock
    ];
  };
  setupCargo = vendor: ''
    export CARGO_HOME="$TMPDIR/hermit-cargo"
    mkdir -p "$CARGO_HOME"
    cat ${vendor}/config.toml > "$CARGO_HOME/config.toml"
    cat >> "$CARGO_HOME/config.toml" <<'EOF'
    [net]
    offline = true
    [build]
    jobs = 1
    EOF
    cmp ${stdLock} ${toolchain}/lib/rustlib/src/rust/library/Cargo.lock
    export SOURCE_DATE_EPOCH=1
  '';
  kernel = pkgs.stdenv.mkDerivation {
    pname = "reader-hermit-kernel";
    version = "0.14.0-2d4d271";
    src = kernelSource;
    patches = [
      ./dual-stack-dhcp.patch
      ./reader-lan-multicast.patch
      ./reader-udp-tx-queue.patch
      ./reader-udp-connected-source.patch
      ./secure-entropy.patch
    ];
    nativeBuildInputs = [ toolchain pkgs.pkg-config ];
    dontConfigure = true;
    hardeningDisable = [ "all" ];
    buildPhase = ''
      runHook preBuild
      ${setupCargo kernelVendor}
      cargo run --offline --locked --package xtask -- build \
        --arch x86_64 --release --target-dir "$PWD/target" \
        --artifact-dir "$PWD/finished" --no-default-features \
        --features dhcpv4,dns,fsgsbase,kernel-stack,loader,mman,pci,tcp,udp,uhyve,virtio-blk,virtio-net,virtio-rng
      runHook postBuild
    '';
    installPhase = ''
      install -Dm444 finished/libhermit.a "$out/lib/libhermit.a"
      printf '%s\n' 2d4d271db7eb1785efae6ee656f0c947ebf29916 > "$out/kernel-revision"
    '';
    dontStrip = true;
  };
  mkGuest = { name, manifestPath, cargoLock, binaryName }:
    let
      vendor = craneLib.vendorMultipleCargoDeps {
        cargoLockList = [ cargoLock stdLock ];
      };
    in pkgs.stdenv.mkDerivation {
      pname = name;
      version = "0.1.0";
      inherit src;
      nativeBuildInputs = [ toolchain pkgs.binutils ];
      dontConfigure = true;
      hardeningDisable = [ "all" ];
      CC_x86_64_unknown_hermit = "${pkgs.stdenv.cc}/bin/cc";
      CFLAGS_x86_64_unknown_hermit = "-ffreestanding -mno-red-zone -fno-stack-protector";
      buildPhase = ''
        runHook preBuild
        ${setupCargo vendor}
        export CARGO_TARGET_DIR="$PWD/guest-target"
        cargo rustc --offline --locked --release \
          --manifest-path ${manifestPath} --bin ${binaryName} \
          --target x86_64-unknown-hermit -Zbuild-std=std,panic_abort \
          -- -Lnative=${kernel}/lib -lstatic=hermit
        readelf -h "guest-target/x86_64-unknown-hermit/release/${binaryName}" \
          | grep -E 'Entry point address:' | grep -vE '0x0$'
        readelf -n "guest-target/x86_64-unknown-hermit/release/${binaryName}" \
          | grep -i hermit
        runHook postBuild
      '';
      installPhase = ''
        install -Dm555 "guest-target/x86_64-unknown-hermit/release/${binaryName}" "$out/bin/${binaryName}"
      '';
      dontStrip = true;
    };
in {
  inherit toolchain kernel mkGuest;
}
