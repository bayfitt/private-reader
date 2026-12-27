{ pkgs }:

let
  date = "2026-12-26";
  component = filename: sha256: {
    inherit filename;
    archive = pkgs.fetchurl {
      url = "https://static.rust-lang.org/dist/${date}/${filename}.tar.xz";
      inherit sha256;
    };
  };
  components = [
    (component "rustc-nightly-x86_64-unknown-linux-gnu" "3b767f8599b9b77598ef2900d14b38a91025f009d05a003b7f788513d29f2068")
    (component "cargo-nightly-x86_64-unknown-linux-gnu" "bacc3ef7217d2f68b3a28815ee38a6cbe1126fefa9cabe721d3a720f917c769d")
    (component "rust-std-nightly-x86_64-unknown-linux-gnu" "c594924703158f450f03bb9b2fd07c1eb5084b0218ec47671ff11d73e8cdf36f")
    (component "rust-std-nightly-x86_64-unknown-none" "3b32578979a684ffca8c37d79d4fad662aeabf4e0f01f892891b795e600c76aa")
    (component "rust-src-nightly" "f40b8922ebb20104849bcc22f89ea6b7475576c37d6d95abcb154950783bb151")
    (component "llvm-tools-nightly-x86_64-unknown-linux-gnu" "36d59ce81817946310960dbfbadc526031409f51fcdcae81b5b43a251b5758ca")
  ];
in pkgs.stdenv.mkDerivation {
  pname = "reader-hermit-rust-toolchain";
  version = "1.103.0-nightly-${date}";
  dontUnpack = true;
  dontConfigure = true;
  dontBuild = true;
  dontStrip = true;
  nativeBuildInputs = [ pkgs.autoPatchelfHook ];
  buildInputs = [ pkgs.stdenv.cc.cc.lib pkgs.zlib ];
  installPhase = ''
    runHook preInstall
    ${pkgs.lib.concatMapStringsSep "\n" (item: ''
      tar -xf ${item.archive}
      bash ${item.filename}/install.sh --prefix="$out" --disable-ldconfig
      rm -rf ${item.filename}
    '') components}
    addAutoPatchelfSearchPath "$out/lib"
    runHook postInstall
  '';
  meta = {
    description = "Pinned Rust nightly, Hermit build-std sources, and LLVM tools";
    license = with pkgs.lib.licenses; [ mit asl20 ];
    platforms = [ "x86_64-linux" ];
  };
}
