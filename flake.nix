{
  description = "Private Reader one-image Hermit backend and Uhyve VMM";
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane/v0.23.3";
    uhyve = {
      url = "github:hermit-os/uhyve/v0.10.1";
      flake = false;
    };
  };
  outputs = { nixpkgs, crane, uhyve, ... }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      files = pkgs.lib.fileset;
      src = files.toSource {
        root = ./.;
        fileset = files.unions [
          ./reader-hermit-pilot/Cargo.toml
          ./reader-hermit-pilot/Cargo.lock
          ./reader-hermit-pilot/patches
          ./reader-hermit-pilot/hermit-hub
          ./reader-hermit-pilot/deploy/rust-std-2026-12-26.Cargo.lock
          ./reader-hermit-pilot/reader-snapshot/Cargo.toml
          ./reader-hermit-pilot/reader-snapshot/src
          ./Cargo.toml
          ./src
          ./assets
          ./reader-sans-cantillation
          ./vendor/krilla
          ./headscale_mini/Cargo.toml
          ./headscale_mini/Cargo.lock
          ./headscale_mini/src
          ./headscale_mini/vendor/tor-dirmgr
          ./headscale_mini/vendor/ts_tls_util
          ./headscale_mini/vendor/socket2
          ./headscale_mini/vendor/tokio
          ./headscale_mini/vendor/async_executors
          ./headscale_mini/vendor/coarsetime
          ./headscale_mini/vendor/dirs-sys
          ./headscale_mini/vendor/boringtun
          ./headscale_mini/third_party/ring
          ./headscale_mini/reader-kem/Cargo.toml ./headscale_mini/reader-kem/src
          ./headscale_mini/reader-hub/Cargo.toml ./headscale_mini/reader-hub/Cargo.lock ./headscale_mini/reader-hub/src
          ./headscale_mini/wg-link/Cargo.toml ./headscale_mini/wg-link/src
          ./headscale_mini/control-proto/Cargo.toml ./headscale_mini/control-proto/src
          ./headscale_mini/peer-wire/Cargo.toml ./headscale_mini/peer-wire/src
          ./headscale_mini/reader-client/Cargo.toml ./headscale_mini/reader-client/src
          ./headscale_mini/reader-nostr/Cargo.toml ./headscale_mini/reader-nostr/src
          ./headscale_mini/reader-derp/Cargo.toml ./headscale_mini/reader-derp/src
        ];
      };
      hermit = import ./reader-hermit-pilot/deploy/hermit { inherit pkgs crane src; };
      vmm = import ./reader-hermit-pilot/deploy/uhyve { inherit pkgs; src = uhyve; };
      hub = hermit.mkGuest {
        name = "reader-hermit-wg-hub";
        binaryName = "reader-hermit-wg-hub";
        manifestPath = "reader-hermit-pilot/hermit-hub/Cargo.toml";
        cargoLock = ./reader-hermit-pilot/Cargo.lock;
      };
      backend = hermit.mkGuest {
        name = "reader-hermit-backend";
        binaryName = "reader-hermit-full";
        manifestPath = "headscale_mini/Cargo.toml";
        cargoLock = ./headscale_mini/Cargo.lock;
        features = [ "full-network" ];
      };
      httpBackend = hermit.mkGuest {
        name = "reader-hermit-http";
        binaryName = "reader-hermit";
        manifestPath = "headscale_mini/Cargo.toml";
        cargoLock = ./headscale_mini/Cargo.lock;
        features = [ "http-only" ];
      };
    in {
      packages.${system} = {
        default = backend;
        hermit-hub = hub;
        reader-hermit = backend;
        reader-hermit-full = backend;
        reader-hermit-backend = backend;
        reader-hermit-http = httpBackend;
        hermit-toolchain = hermit.toolchain;
        hermit-kernel = hermit.kernel;
        uhyve-vmm = vmm.uhyve;
        uhyve-runner = vmm.runner;
      };
      checks.${system} = { inherit hub backend httpBackend; inherit (vmm) uhyve; };
    };
}
