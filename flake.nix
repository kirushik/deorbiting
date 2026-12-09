{
  # Dev shell plus a release package.
  #
  #   direnv allow          # or: nix develop — then plain `cargo run`
  #   nix build             # dist profile, ephemeris embedded -> ./result/bin/deorbiting
  #   nix run
  description = "Deorbiting: asteroid deflection orbital mechanics simulator";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nixpkgs, rust-overlay, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      perSystem =
        pkgs:
        let
          inherit (pkgs) lib;
          rustBin = rust-overlay.lib.mkRustBin { } pkgs;
          pin = (lib.importTOML ./rust-toolchain.toml).toolchain;
          rustToolchain = rustBin.fromRustupToolchain (
            pin
            // {
              profile = "minimal";
              components = (pin.components or [ ]) ++ [
                "rust-src"
                "rust-analyzer"
              ];
            }
          );
          # The package needs neither wasm nor rust-analyzer.
          rustBuild = rustBin.fromRustupToolchain (pin // { profile = "minimal"; targets = [ ]; components = [ ]; });

          # Loaded at run time by winit/wgpu, so they have to be on
          # LD_LIBRARY_PATH, not merely in buildInputs.
          runtimeLibs = with pkgs; [
            vulkan-loader
            libGL
            wayland
            libxkbcommon
            libx11
            libxcursor
            libxi
            libxrandr
            libxcb
          ];
          # Linked at build time (bevy_audio -> alsa, gilrs -> udev).
          linkLibs = with pkgs; [
            alsa-lib
            udev
          ];
          # .cargo/config.toml links with -fuse-ld=lld.
          buildTools = with pkgs; [
            pkg-config
            lld
          ];

          rustPlatform = pkgs.makeRustPlatform {
            cargo = rustBuild;
            rustc = rustBuild;
          };

          cargoToml = lib.importTOML ./Cargo.toml;
        in
        {
          package = rustPlatform.buildRustPackage {
            pname = cargoToml.package.name;
            inherit (cargoToml.package) version;

            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./.cargo
                ./src
                ./assets
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;

            buildType = "dist";
            buildFeatures = [ "embedded-ephemeris" ];
            # The test suite runs in CI and from the dev shell; it needs the
            # tests/ tree and is slow under the dist profile.
            doCheck = false;
            # The cargo hook forces the profile's strip off; strip symbols here.
            stripAllList = [ "bin" ];

            nativeBuildInputs = buildTools ++ [ pkgs.makeWrapper ];
            buildInputs = linkLibs ++ runtimeLibs;

            postFixup = ''
              wrapProgram $out/bin/deorbiting \
                --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
            '';

            meta = {
              description = cargoToml.package.description or "Asteroid deflection orbital mechanics simulator";
              license = lib.licenses.gpl3Plus;
              mainProgram = "deorbiting";
              platforms = systems;
            };
          };

          shell = pkgs.mkShell {
            name = "deorbiting";
            nativeBuildInputs = [ rustToolchain ] ++ buildTools;
            buildInputs = linkLibs ++ runtimeLibs;
            packages = with pkgs; [
              cargo-deny
              # scripts/export_horizons_ephemeris.py
              python3
            ];

            LD_LIBRARY_PATH = lib.makeLibraryPath runtimeLibs;

            shellHook = ''
              # Some environments export NIX_CFLAGS_LINK=-L/usr/lib, which makes
              # the linker bind against the host's glibc. Nothing here needs it.
              unset NIX_CFLAGS_LINK
            '';
          };
        };
    in
    {
      packages = forAllSystems (pkgs: {
        default = (perSystem pkgs).package;
      });
      devShells = forAllSystems (pkgs: {
        default = (perSystem pkgs).shell;
      });
      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
