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

          # plugins/ is read by the tests, and po/ is built into lsu-core.
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
              ./plugins
              (lib.fileset.maybeMissing ./po)
            ];
          };

          cargoLock.lockFile = ./Cargo.lock;

          meta = {
            description = "Sim racing utilities for Linux";
            homepage = "https://github.com/srounce/linux-simracing-utils";
            license = lib.licenses.gpl3Only;
            mainProgram = "lsu";
            platforms = [ system ];
          };
        };

      lsu = mkLsu pkgs.rustPlatform;
      # Linked against musl with no dynamic loader, so one file runs on any
      # distribution. This is what releases ship.
      lsu-static = mkLsu pkgs.pkgsStatic.rustPlatform;

      # What the GUI toolkit opens at run time, without linking against it.
      guiRuntimeLibs = lib.makeLibraryPath (
        with pkgs;
        [
          fontconfig
          libxkbcommon
          wayland
          libx11
          libxcursor
          libxi
          libxcb
        ]
      );
      # Kept out of the other packages, which must not pull in a GUI toolkit.
      lsu-gui = lsu.overrideAttrs (old: {
        pname = "lsu-gui";
        # With lsu next to it, which launchers and plugins call.
        cargoBuildFlags = [
          "-p"
          "lsu-gui"
          "-p"
          "lsu"
        ];
        cargoTestFlags = [
          "-p"
          "lsu-gui"
        ];
        nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.pkg-config ];
        buildInputs = (old.buildInputs or [ ]) ++ [ pkgs.fontconfig ];
        # A search path in the binary, not LD_LIBRARY_PATH, which the Wine
        # it starts would inherit.
        postFixup = ''
          patchelf --add-rpath ${guiRuntimeLibs} $out/bin/lsu-gui
        '';
        meta = old.meta // {
          mainProgram = "lsu-gui";
        };
      });

      # What lsu puts next to its winetricks. Only tools.yml builds it, and
      # crates/lsu-core/src/cabextract.rs pins the hash of the result.
      cabextract-static = pkgs.pkgsStatic.cabextract;
    in
    {
      packages.${system} = {
        inherit
          lsu
          lsu-static
          lsu-gui
          cabextract-static
          ;
        default = lsu;
      };

      checks.${system}.lsu = lsu;

      devShells.${system}.default = pkgs.mkShell {
        inputsFrom = [
          lsu
          lsu-gui
        ];
        # For running a development build of lsu-gui.
        LD_LIBRARY_PATH = guiRuntimeLibs;
        packages = with pkgs; [
          clippy
          rustfmt
          rust-analyzer
        ];
      };

      formatter.${system} = pkgs.nixfmt;
    };
}
