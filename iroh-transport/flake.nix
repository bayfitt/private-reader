{
  description = "Private Reader catalog over Iroh in a shell-less Linux UKI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs = { nixpkgs, crane, ... }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      static = pkgs.pkgsStatic;
      craneLib = crane.mkLib static;
      kernel = pkgs.linuxPackages_latest.kernel;
      server = craneLib.buildPackage {
        pname = "private-reader-iroh";
        version = "0.1.0";
        src = craneLib.cleanCargoSource ./.;
        cargoExtraArgs = "--locked --package private-reader-iroh";
        CARGO_BUILD_TARGET = "x86_64-unknown-linux-musl";
        LIBSQLITE3_FLAGS = "-DSQLITE_MAX_MMAP_SIZE=17179869184";
        strictDeps = true;
        doCheck = false;
      };

      # Start from an empty configuration to omit shells and server applets.
      busybox = static.busybox.overrideAttrs {
        pname = "iroh-uki-busybox";
        configurePhase = ''
          runHook preConfigure
          export KCONFIG_NOTIMESTAMP=1
          make allnoconfig
          sed -i 's/^CONFIG_SH_IS_ASH=y$/# CONFIG_SH_IS_ASH is not set/' .config
          for option in STATIC BUSYBOX SH_IS_NONE IFCONFIG IP FEATURE_IP_ADDRESS FEATURE_IP_LINK FEATURE_IP_ROUTE UDHCPC; do
            sed -i "/^# CONFIG_''${option} is not set$/d; /^CONFIG_''${option}=/d" .config
            printf 'CONFIG_%s=y\n' "$option" >> .config
          done
          sed -i '/^CONFIG_CROSS_COMPILER_PREFIX=/d' .config
          printf 'CONFIG_CROSS_COMPILER_PREFIX="%s"\n' '${static.stdenv.cc.targetPrefix}' >> .config
          make oldconfig < <(yes "")
          runHook postConfigure
        '';
        installPhase = "install -Dm755 busybox $out/bin/busybox";
        postInstall = "";
        doInstallCheck = false;
      };

      nft = static.nftables.override { withCli = false; withXtables = false; };

      uki = pkgs.runCommand "private-reader-uki" {
        nativeBuildInputs = with pkgs; [ binutils cpio gzip python3 xz zstd systemdUkify ];
        SOURCE_DATE_EPOCH = "1";
      } ''
        mkdir -p "$out/bin"
        ln -s ${server}/bin/private-reader-iroh "$out/bin/private-reader-iroh"
        bash ${./uki}/pack-initramfs.sh \
          ${kernel.modules}/lib/modules/${kernel.modDirVersion} \
          ${server}/bin/private-reader-iroh \
          ${busybox}/bin/busybox \
          ${nft}/bin/nft \
          ${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt \
          "$out/initramfs.cpio.zst"
        ukify build \
          --stub=${pkgs.systemdUkify}/lib/systemd/boot/efi/linuxx64.efi.stub \
          --linux=${kernel}/bzImage \
          --initrd="$out/initramfs.cpio.zst" \
          --uname=${kernel.modDirVersion} \
          --os-release=@${./uki/os-release} \
          --cmdline="console=ttyS0 rdinit=/init panic=-1 quiet" \
          --output="$out/iroh-server.efi"
      '';
    in {
      packages.${system} = {
        default = uki;
        inherit server;
      };
    };
}
