# work-atlas -- read a directory of projects and write their atlas
#
# SPDX-License-Identifier: MIT
# Copyright © 2026 Josep Bigorra <jjbigorra@gmail.com>

{
  description = "work-atlas: scan project directories and generate architecture, domain and dependency documentation";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f system nixpkgs.legacyPackages.${system});
    in
    {
      # The package is default.nix, the recipe the release ritual and the Guix
      # manifest read; the flake only names it for each system.
      packages = forAll (system: pkgs: {
        work-atlas = pkgs.callPackage ./default.nix { };
        default = self.packages.${system}.work-atlas;
      });

      devShells = forAll (system: pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${system}.work-atlas ];
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            rust-analyzer
            rustPlatform.rustLibSrc
            # The optional half: curl fetches Mermaid once, ffmpeg assembles the
            # videos, and a run with neither still writes every page.
            ffmpeg
            curl
          ];
          shellHook = ''
            export RUST_SRC_PATH=${pkgs.rustPlatform.rustLibSrc}
          '';
        };
      });

      checks = forAll (system: _: {
        default = self.packages.${system}.work-atlas;
      });
    };
}
