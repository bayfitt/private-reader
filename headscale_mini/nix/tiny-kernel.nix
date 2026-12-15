{ pkgs }:

let
  linux = pkgs.linuxPackages_6_12.kernel;
in
pkgs.stdenv.mkDerivation {
  pname = "reader-tiny-kernel";
  version = linux.version;
  src = linux.src;

  nativeBuildInputs = with pkgs; [
    bc
    binutils
    bison
    flex
    gnumake
    elfutils
    elfutils.dev
    ncurses
    openssl
    perl
    pkg-config
    python3
  ];
  buildInputs = with pkgs; [ elfutils zlib ];

  strictDeps = true;
  dontConfigure = true;
  dontFixup = true;

  buildPhase = ''
    runHook preBuild
    export ARCH=x86_64
    export LC_ALL=C
    export TZ=UTC
    export SOURCE_DATE_EPOCH=1
    export KBUILD_BUILD_TIMESTAMP="1970-01-01 00:00:01 UTC"
    export KBUILD_BUILD_USER=reader
    export KBUILD_BUILD_HOST=nix
    export KBUILD_BUILD_VERSION=1
    export KBUILD_BUILD_SALT=reader-tiny
    export HOSTCFLAGS="''${HOSTCFLAGS:-} -I${pkgs.elfutils.dev}/include"
    export HOSTLDFLAGS="''${HOSTLDFLAGS:-} -L${pkgs.elfutils}/lib"

    make ARCH=x86_64 tinyconfig
    scripts/kconfig/merge_config.sh -m .config ${./reader-tiny.config}
    make ARCH=x86_64 olddefconfig

    require_y() {
      missing=0
      for symbol in "$@"; do
        if ! grep -qx "CONFIG_$symbol=y" .config; then
          echo "required kernel option CONFIG_$symbol=y was not selected" >&2
          missing=1
        fi
      done
      test "$missing" -eq 0
    }
    require_n() {
      missing=0
      for symbol in "$@"; do
        if grep -Eq "^CONFIG_$symbol=[my]$" .config; then
          echo "kernel option CONFIG_$symbol must be disabled" >&2
          missing=1
        fi
      done
      test "$missing" -eq 0
    }
    # Reject Kconfig substitutions, including settings silently lost when a
    # prerequisite changes. Invisible disabled options may be entirely absent.
    fragment=${./reader-tiny.config}
    require_y $(sed -n 's/^CONFIG_\([A-Z0-9_]*\)=y$/\1/p' "$fragment")
    require_n $(sed -n 's/^# CONFIG_\([A-Z0-9_]*\) is not set$/\1/p' "$fragment")
    while read -r entry; do
      grep -Fxq "$entry" .config || { echo "Kconfig dropped $entry" >&2; exit 1; }
    done < <(grep -E '^CONFIG_.*=([0-9]+|".*")$' "$fragment")

    cp .config "$NIX_BUILD_TOP/reader-tiny.config"
    make -j"''${NIX_BUILD_CORES:-1}" ARCH=x86_64 vmlinux
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    cp vmlinux "$out/vmlinux"
    cp "$NIX_BUILD_TOP/reader-tiny.config" "$out/config"
    strip --strip-all "$out/vmlinux"
    readelf -h "$out/vmlinux" | grep -Fq 'Advanced Micro Devices X86-64'
    readelf -h "$out/vmlinux" | grep -Fq 'EXEC (Executable file)'
    if readelf -l "$out/vmlinux" | grep -Fq 'INTERP'; then
      echo "kernel ELF must not have a dynamic interpreter" >&2
      exit 1
    fi
    if readelf -S "$out/vmlinux" | grep -Eq '\.debug_(info|line|abbrev)'; then
      echo "debug information was not stripped from vmlinux" >&2
      exit 1
    fi
    chmod 0444 "$out/vmlinux" "$out/config"
    runHook postInstall
  '';

  meta = {
    description = "Small built-in-driver Linux kernel for the Firecracker reader guest";
    platforms = [ "x86_64-linux" ];
  };
}
