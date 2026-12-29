{
  description = "Sim racing utilities for Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      # The bundled Wine is amd64 only.
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
      inherit (pkgs) lib;

      mkLsu =
        rustPlatform:
        rustPlatform.buildRustPackage {
          pname = "lsu";
          version = (lib.importTOML ./Cargo.toml).workspace.package.version;

          # lib/ is embedded in the binary and plugins/ is read by the tests.
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
              ./lib
              ./plugins
            ];
          };

          cargoLock.lockFile = ./Cargo.lock;

          meta = {
            description = "Sim racing utilities for Linux";
            homepage = "https://github.com/srounce/linux-simracing-utils";
            license = lib.licenses.gpl2Only;
            mainProgram = "lsu";
            platforms = [ system ];
          };
        };

      lsu = mkLsu pkgs.rustPlatform;
      # Linked against musl with no dynamic loader, so one file runs on any
      # distribution. This is what releases ship.
      lsu-static = mkLsu pkgs.pkgsStatic.rustPlatform;
    in
    {
      packages.${system} = {
        inherit lsu lsu-static;
        default = lsu;
      };

      checks.${system}.lsu = lsu;

      devShells.${system}.default = pkgs.mkShell {
        inputsFrom = [ lsu ];
        packages = with pkgs; [
          clippy
          rustfmt
          rust-analyzer
        ];
      };

      formatter.${system} = pkgs.nixfmt;
    };
}
