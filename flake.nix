{
  description = "Private Reader Hermit WireGuard hub and Uhyve VMM";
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
          ./reader-hermit-pilot/reader-snapshot/Cargo.toml
          ./reader-hermit-pilot/reader-snapshot/src
          ./headscale_mini/reader-hub/Cargo.toml ./headscale_mini/reader-hub/src
          ./headscale_mini/wg-link/Cargo.toml ./headscale_mini/wg-link/src
          ./headscale_mini/control-proto/Cargo.toml ./headscale_mini/control-proto/src
          ./headscale_mini/peer-wire/Cargo.toml ./headscale_mini/peer-wire/src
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
    in {
      packages.${system} = {
        default = hub;
        hermit-hub = hub;
        hermit-toolchain = hermit.toolchain;
        hermit-kernel = hermit.kernel;
        uhyve-vmm = vmm.uhyve;
        uhyve-runner = vmm.runner;
      };
      checks.${system} = { inherit hub; inherit (vmm) uhyve; };
    };
}
