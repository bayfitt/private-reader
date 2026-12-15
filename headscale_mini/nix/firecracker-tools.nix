{ pkgs }:
let
  version = "1.18.0";
  suffix = "v${version}-x86_64";
  archive = pkgs.fetchurl {
    url = "https://github.com/firecracker-microvm/firecracker/releases/download/v${version}/firecracker-${suffix}.tgz";
    sha256 = "1ac8eec866dd5eea14efecf6323e22b23eea24054545338a5b34bc5bca6623cd";
  };
in pkgs.runCommand "reader-firecracker-tools-${version}" { nativeBuildInputs = [ pkgs.binutils ]; } ''
  for tool in firecracker jailer; do
    tar -xzf ${archive} "release-${suffix}/$tool-${suffix}"
    install -Dm0555 "release-${suffix}/$tool-${suffix}" "$out/bin/$tool"
    if readelf -l "$out/bin/$tool" | grep -q INTERP; then exit 1; fi
    "$out/bin/$tool" --version | grep -F 'v${version}'
  done
''
