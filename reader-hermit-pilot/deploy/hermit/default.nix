{ pkgs, crane, src }:

let
  toolchain = import ./toolchain.nix { inherit pkgs; };
  craneLib = crane.mkLib pkgs;
  stdLock = ../rust-std-2026-12-26.Cargo.lock;
  kernelSource = pkgs.fetchzip {
    url = "https://codeload.github.com/hermit-os/kernel/tar.gz/daa8920808653073809bca0b9155853dcd97252e";
    extension = "tar.gz";
    hash = "sha256-zXQPz15Buu6DqSZW2f+udyKuhYuVKY6mGgTq7oVjfgA=";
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
    version = "0.14.0-daa8920";
    src = kernelSource;
    patches = [
      ./reader-lan-multicast.patch
      ./secure-entropy.patch
      ./builtins-no-lto.patch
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
      printf '%s\n' daa8920808653073809bca0b9155853dcd97252e > "$out/kernel-revision"
    '';
    dontStrip = true;
  };
  mkGuest = { name, manifestPath, cargoLock, binaryName, features ? [] }:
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
          ${pkgs.lib.optionalString (features != []) "--features ${pkgs.lib.concatStringsSep "," features}"} \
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
