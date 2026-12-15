{ pkgs }:

let
  date = "2026-12-01";
  component = filename: sha256: {
    inherit filename;
    archive = pkgs.fetchurl {
      url = "https://static.rust-lang.org/dist/${date}/${filename}.tar.xz";
      inherit sha256;
    };
  };
  components = [
    (component "rustc-nightly-x86_64-unknown-linux-gnu" "c64b6c275bb46104f5c1318f025f11ae2ff5a945240c2be4cb9accb1f71395fc")
    (component "cargo-nightly-x86_64-unknown-linux-gnu" "178b54e8db594e818c0ebffae7789cfbea7a49bb5ef9f14b71311d7c27babd6e")
    (component "rust-std-nightly-x86_64-unknown-linux-gnu" "c399da246f0ca2adfab39a285b4655dcf2701ecb67962ef406cf464966d2911b")
    (component "rust-std-nightly-x86_64-unknown-none" "cbd4e8242fa7b30c517292b0e4587c5b3625026b7bf79a28940ed70f1b41f0fe")
    (component "rust-src-nightly" "9655d013e860d748aeb61a251ed85a564588fb35f5cffaadafc9572db7e4db66")
    (component "llvm-tools-nightly-x86_64-unknown-linux-gnu" "0a8918930c90502afb755ee30117226c5766022bd1bf11f27580bd74523feb23")
  ];
in pkgs.stdenv.mkDerivation {
  pname = "reader-hermit-rust-toolchain";
  version = "1.102.0-nightly-${date}";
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
