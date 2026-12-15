{ pkgs, kernel }:

let
  extractVmlinux = pkgs.fetchurl {
    url = "https://raw.githubusercontent.com/gregkh/linux/v6.12.121/scripts/extract-vmlinux";
    hash = "sha256-l8/u61HeF/S1koxUQrVuVYExTd7zzt8lI74gSdeTlK8=";
  };
in
pkgs.runCommand "reader-firecracker-kernel" {
  nativeBuildInputs = [
    pkgs.binutils
    pkgs.gzip
    pkgs.xz
    pkgs.bzip2
    pkgs.lzop
    pkgs.lz4
    pkgs.zstd
  ];
} ''
  mkdir -p "$out"
  sh ${extractVmlinux} ${kernel}/bzImage > "$out/vmlinux"
  test -s "$out/vmlinux"
  readelf -h "$out/vmlinux" | grep -Fq 'Advanced Micro Devices X86-64'
  readelf -l "$out/vmlinux" | grep -Fq 'INTERP' && {
    echo "Firecracker kernel must be an uncompressed static ELF" >&2
    exit 1
  }
  chmod 0444 "$out/vmlinux"
''
