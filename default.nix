# Mimir -- read a directory of projects and write their atlas
#
# SPDX-License-Identifier: MIT
# Copyright © Josep Bigorra <jjbigorra@gmail.com>

{
  lib,
  rustPlatform,
  stdenv,
}:

rustPlatform.buildRustPackage (finalAttrs: {
  pname = "mimir";
  version = "0.6.0";

  src = lib.cleanSourceWith {
    src = ./.;
    filter =
      path: type:
      let
        base = baseNameOf (toString path);
      in
      !(builtins.elem (toString path) [ (toString ./target) ])
      && !(builtins.elem base [ "result" "dist" ".direnv" ])
      && lib.cleanSourceFilter path type;
  };

  cargoLock.lockFile = ./Cargo.lock;

  doCheck = true;

  # The suite writes atlases into temporary directories and asks for the home
  # directory, which it refuses to wipe: without one the refusal fails the run.
  checkPhase = ''
    runHook preCheck
    export HOME=$TMPDIR
    cargo test --locked
    runHook postCheck
  '';

  installPhase = ''
    runHook preInstall

    # Nix's cargo is always told a target triple, so the binary is written under
    # target/<triple>/release rather than target/release.
    install -Dm755 "target/${stdenv.hostPlatform.rust.rustcTargetSpec}/release/mimir" \
      $out/bin/mimir
    install -Dm644 README.org $out/share/doc/mimir/README.org
    install -Dm644 NEWS.org $out/share/doc/mimir/NEWS.org
    install -Dm644 LICENSE $out/share/licenses/mimir/LICENSE

    runHook postInstall
  '';

  meta = with lib; {
    description = "Generate architecture and domain documentation from a directory of projects";
    homepage = "https://github.com/jjba23/mimir";
    license = licenses.mit;
    mainProgram = "mimir";
    platforms = platforms.unix;
  };
})
