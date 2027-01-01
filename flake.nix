{
  description = "store-ntwk: bytes by hash, kept in n copies across a ntwk's members";

  inputs = {
    # Its packages: the wasms the core is composed with and ntwk-host embeds. The same revision as
    # ntwk-host and ntwk-syncer in Cargo.lock: tools/update-deps.sh moves both
    ntwk.url = "github:colinrozzi/ntwk";

    # the same Rust as ntwk's
    nixpkgs.follows = "ntwk/nixpkgs";

    # What runs the app on a machine: only the tests use it
    keeper.url = "github:colinrozzi/keeper";
  };

  outputs = { self, nixpkgs, ntwk, keeper, ... }:
    let
      inherit (nixpkgs) lib;
      eachSystem = f: lib.genAttrs (lib.attrNames ntwk.packages) (system:
        f nixpkgs.legacyPackages.${system} ntwk.packages.${system} system);

      # What's wrong if Cargo.lock and flake.lock have different ntwks, or ""
      mismatch =
        let
          source = (lib.findFirst (p: p.name == "ntwk-host") { } (lib.importTOML ./Cargo.lock).package).source or "";
          crates = lib.last (lib.splitString "#" source);
          wasms = ntwk.rev or "a local checkout";
        in
        lib.optionalString (crates != wasms) ''
          two different ntwks: tools/update-deps.sh takes the newest for both
            Cargo.lock (ntwk-host, ntwk-syncer): ${if source == "" then "a local checkout (tools/local-deps.sh is on: use ./build.sh)" else crates}
            flake.lock (its wasms): ${wasms}'';

      vendored = lockFile: { inherit lockFile; allowBuiltinFetchGit = true; };
    in
    {
      packages = eachSystem (pkgs: ntwkPkgs: _:
        let
          # One of the actors, built as build.sh does. The core's manifest is for the root, which has it built
          # in; bytes/ is for the core and the rules
          wasm = dir: pkgs.stdenv.mkDerivation {
            name = "store-${dir}";
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [ (./. + "/${dir}") ./core/manifest.toml ./bytes ];
            };
            sourceRoot = "source/${dir}";
            cargoDeps = pkgs.rustPlatform.importCargoLock (vendored (./. + "/${dir}/Cargo.lock"));
            nativeBuildInputs = with pkgs; [ cargo rustc lld rustPlatform.cargoSetupHook ];
            buildPhase = ''
              runHook preBuild
              cargo build --release --offline --locked --target wasm32-unknown-unknown --target-dir target
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              install -Dm644 -t $out target/wasm32-unknown-unknown/release/*.wasm
              runHook postInstall
            '';
            # the wasm as cargo made it
            dontFixup = true;
          };
          wasms = ntwkPkgs.default;

          # Cargo.toml or Cargo.lock without this package's version, which no dependency has a part in: a new
          # version alone leaves host-deps as it is
          unversioned = file: lib.replaceStrings
            [ "name = \"store-ntwk\"\nversion = \"${(lib.importTOML ./Cargo.toml).package.version}\"" ]
            [ "name = \"store-ntwk\"\nversion = \"0.0.0\"" ]
            (lib.readFile file);
          hostVendor = pkgs.rustPlatform.importCargoLock {
            lockFileContents = unversioned ./Cargo.lock;
            allowBuiltinFetchGit = true;
          };
        in
        rec {
          # The app without its host, for another to run it (a keeper): its root, store-app.wasm; the
          # packages that spawns, each by its file's name; and the manifest its node runs with, which
          # its setup takes. No check here that Cargo.lock has the same ntwk: with
          # tools/local-deps.sh on, or in a flake that has this one follow its ntwk, it needn't. A release has to
          app = pkgs.runCommand "store-app" { nativeBuildInputs = [ ntwkPkgs.ntwk-compose ]; } ''
            mkdir $out
            cp ${wasm "app"}/store_app.wasm $out/store-app.wasm
            cp ${wasms}/ntwk-node.wasm $out/
            cp ${ntwk}/node/manifest.toml $out/ntwk-node.toml
            ntwk-compose -o $out/store-core.wasm ${wasm "core"}/store_core.wasm \
              ${wasm "rules"}/store_rules.wasm ${wasms}/ntwk-sync.wasm ${wasms}/ntwk-peers.wasm ${wasms}/ntwk-causal.wasm ${wasms}/ntwk-client.wasm \
              ${wasms}/ntwk-accepting.wasm
          '';

          # What the host and its tests depend on, compiled as `cargo test --release` does in the dev shell:
          # target.tar.zst, and the config.toml with which cargo takes the same sources. It changes with
          # Cargo.toml, Cargo.lock and ntwk's wasms, not with the code here. tools/ci-target.sh puts it in place
          host-deps = pkgs.stdenv.mkDerivation {
            name = "store-ntwk-host-deps";
            dontUnpack = true;
            # as the dev shell's, so cargo finds nothing to do again there
            nativeBuildInputs = with pkgs; [ cargo rustc lld pkg-config zstd ];
            buildInputs = [ pkgs.openssl ] ++ lib.optional pkgs.stdenv.hostPlatform.isDarwin pkgs.libiconv;
            NTWK_WASMS = "${wasms}";
            cargoToml = unversioned ./Cargo.toml;
            cargoLock = unversioned ./Cargo.lock;
            passAsFile = [ "cargoToml" "cargoLock" ];
            buildPhase = ''
              runHook preBuild
              # A build script can name a file that another crate made, by its path here, and cargo then looks
              # whether that is still there: so target/ is made where it stays
              export CARGO_HOME=$PWD/cargo-home CARGO_TARGET_DIR=$out/target
              mkdir -p $CARGO_HOME src bytes/src
              sed 's|^directory = .*|directory = "${hostVendor}"|' ${hostVendor}/.cargo/config.toml > $CARGO_HOME/config.toml
              cp $cargoTomlPath Cargo.toml
              cp $cargoLockPath Cargo.lock
              cp ${./bytes/Cargo.toml} bytes/Cargo.toml
              touch src/lib.rs bytes/src/lib.rs
              echo 'fn main() {}' > src/main.rs
              cargo test --release --no-run --offline --locked
              # the empty crates standing in for this repo's own: only the dependencies stay
              cargo clean --release --offline -p store-ntwk -p store-bytes
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              cp $CARGO_HOME/config.toml $out/
              tar -C $out/target -c release | zstd -T0 -10 -o $out/target.tar.zst
              find $out/target -type f -not -path "*/release/build/*/out/*" -delete
              find $out/target -type d -empty -delete
              runHook postInstall
            '';
            dontFixup = true;
          };

          # What a release has (.github/workflows/release.yml): the app's files, each with its .sha256
          release = if mismatch != "" then throw mismatch else pkgs.runCommand "store-release" { } ''
            install -Dm644 -t $out ${app}/*
            cd $out
            for f in *; do sha256sum $f > $f.sha256; done
          '';

          default =
            if mismatch != "" then throw mismatch else
            pkgs.rustPlatform.buildRustPackage {
              pname = "store-ntwk";
              version = (lib.importTOML ./Cargo.toml).package.version;
              src = lib.fileset.toSource {
                root = ./.;
                fileset = lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./src ./bytes ];
              };
              cargoLock = vendored ./Cargo.lock;
              nativeBuildInputs = [ pkgs.pkg-config ];
              # nixpkgs has aws-lc-sys and zstd-sys use the system's
              buildInputs = [ pkgs.aws-lc pkgs.zstd ];
              # ntwk-host and ntwk-syncer embed the node and the syncer from here
              NTWK_WASMS = "${wasms}";
              # where src/runtime.rs embeds the actors from
              preBuild = ''
                install -Dm644 ${app}/store-app.wasm app/target/wasm32-unknown-unknown/release/store_app.wasm
                install -Dm644 -t build ${app}/store-core.wasm
              '';
              # the tests talk over loopback
              doCheck = false;
              meta.mainProgram = "store-ntwk";
            };
        });

      devShells = eachSystem (pkgs: ntwkPkgs: system:
        let
          shell = more: pkgs.mkShell ({
            packages = [ ntwkPkgs.ntwk-compose ] ++ (with pkgs; [ cargo rustc clippy rustfmt lld pkg-config ]);
            buildInputs = [ pkgs.openssl ] ++ lib.optional pkgs.stdenv.hostPlatform.isDarwin pkgs.libiconv;
            # build.sh stops on this
            NTWK_MISMATCH = mismatch;
            shellHook = ''
              export NTWK_WASMS="''${NTWK_LOCAL_WASMS:-${ntwkPkgs.default}}"
            '';
          } // more);
        in
        rec {
          # what build.sh needs
          default = shell { };

          # and what the tests need besides: a keeper, and the app for it, as nix builds it from here
          test = shell {
            KEEPER = lib.getExe keeper.packages.${system}.default;
            STORE_APP = "${self.packages.${system}.app}";
          };

          # and what CI compiles with: tools/ci-target.sh puts the host's dependencies, compiled, in target/, and
          # their sources, for cargo, in $CARGO_HOME
          ci = test.overrideAttrs (old: {
            nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.zstd ];
            HOST_DEPS = "${self.packages.${system}.host-deps}";
            shellHook = old.shellHook + ''
              export CARGO_HOME=$PWD/target/ci-cargo-home
            '';
          });
        });
    };
}
