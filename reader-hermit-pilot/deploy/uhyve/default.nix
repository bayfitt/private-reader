{ pkgs, src }:

let
  uhyve = pkgs.rustPlatform.buildRustPackage {
    pname = "uhyve";
    version = "0.10.1";
    inherit src;
    patches = [ ./rx-frame-capacity.patch ];
    cargoLock.lockFile = "${src}/Cargo.lock";
    doCheck = false;
    meta = {
      description = "Hermit-specific virtual machine monitor";
      mainProgram = "uhyve";
      platforms = pkgs.lib.platforms.linux;
    };
  };

  runner = pkgs.writeShellApplication {
    name = "run-hermit-uhyve";
    runtimeInputs = with pkgs; [ coreutils findutils iproute2 util-linux ];
    text = ''
      export UHYVE_BIN=${uhyve}/bin/uhyve
      exec ${pkgs.bash}/bin/bash ${./run.sh} "$@"
    '';
  };
in {
  inherit uhyve runner;
}
