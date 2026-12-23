{ inputs, ... }:

{
  perSystem =
    { pkgs, self', ... }:
    let
      midnightDidPackages = inputs.midnight-did-toolchain.packages.${pkgs.stdenv.hostPlatform.system};
      rustToolchain = inputs.fenix.packages.${pkgs.stdenv.hostPlatform.system}.toolchainOf {
        channel = "1.99.0";
        sha256 = "sha256-zm3dyIY2T414ZRR3EhLOvptzG6gta4WZUcawzMUWtqI=";
      };
      rustPlatform = pkgs.makeRustPlatform {
        cargo = rustToolchain.cargo;
        rustc = rustToolchain.rustc;
      };
      compactSource =
        (builtins.fromJSON (builtins.readFile ../../config/midnight-integration-compatibility.json))
        .wallet.compact;
      # Match both fields in nixpkgs' vendor lookup. One Ledger Git tree
      # contains midnight-transient-crypto 2.2.0 and 3.1.0.
      cargoVendorPath = pkgs.path + "/pkgs/build-support/rust";
      cargoVendorSource = builtins.readFile (cargoVendorPath + "/import-cargo-lock.nix");
      lookupByName = ''select(.name == "''${pkg.name}")'';
      lookupByVersion = ''select(.name == "''${pkg.name}" and .version == "''${pkg.version}")'';
      flatVendorLink = ''ln -s "$crate" $out/$(basename "$crate" | cut -c 34-)'';
      flatGitSourceConfig = ''cat "$crate/.cargo-config" >> $out/.cargo/config.toml'';
      # Keep the indentation of nixpkgs' enclosing string so its shell
      # heredocs still start and end at column zero after Nix parses it.
      indentVendorScript =
        script: builtins.replaceStrings [ "\n" ] [ "\n              " ] (pkgs.lib.removeSuffix "\n" script);
      versionedCargoVendor =
        assert builtins.length (pkgs.lib.splitString lookupByName cargoVendorSource) == 3;
        assert builtins.length (pkgs.lib.splitString flatVendorLink cargoVendorSource) == 2;
        assert builtins.length (pkgs.lib.splitString flatGitSourceConfig cargoVendorSource) == 2;
        import (
          builtins.toFile "oxid-import-cargo-lock.nix" (
            builtins.replaceStrings
              [
                lookupByName
                flatVendorLink
                flatGitSourceConfig
                "  jq,\n"
                "readFile ./replace-workspace-values.py"
              ]
              [
                lookupByVersion
                # Cargo directory sources are indexed by name and version.
                # A Git package must not shadow its crates.io counterpart.
                (indentVendorScript ''
                  destination="$out"
                  if [ -e "$crate/.cargo-config" ]; then
                    sourceHash=$(sha256sum "$crate/.cargo-config" | cut -d' ' -f1)
                    destination="$out/.cargo/git-$sourceHash"
                    mkdir -p "$destination"
                  fi
                  ln -sT "$crate" "$destination/$(basename "$crate" | cut -c 34-)"
                '')
                (indentVendorScript ''
                  sed "s/^replace-with = \"vendored-sources\"$/replace-with = \"vendored-git-$sourceHash\"/" \
                    "$crate/.cargo-config" >> "$out/.cargo/config.toml"
                  printf '\n[source.vendored-git-%s]\ndirectory = "cargo-vendor-dir/.cargo/git-%s"\n' \
                    "$sourceHash" "$sourceHash" >> "$out/.cargo/config.toml"
                '')
                "  jq,\n  workspaceValuesSource,\n"
                "workspaceValuesSource"
              ]
              cargoVendorSource
          )
        );
      buildRustPackage = rustPlatform.buildRustPackage.override {
        importCargoLock = pkgs.buildPackages.callPackage versionedCargoVendor {
          inherit (rustToolchain) cargo;
          workspaceValuesSource = builtins.readFile (cargoVendorPath + "/replace-workspace-values.py");
          # The legacy crate includes a public parameter from a sibling
          # directory in Ledger's Git tree. Preserve those bytes in its
          # standalone vendored package.
          runCommand =
            name: attrs: script:
            pkgs.buildPackages.runCommand name attrs (
              script
              + pkgs.lib.optionalString (name == "midnight-transient-crypto-2.2.0") ''
                # The crates.io package has the same name and version. Only
                # the Git vendor recipe sets tree to the crate source path.
                if [[ -v tree ]]; then
                  parameter=bls_midnight_2p14
                  install -D -m 444 "$tree/../transient-crypto/static/$parameter" "$out/static/$parameter"
                  chmod u+w "$out/src"
                  substituteInPlace "$out/src/proofs.rs" \
                    --replace-fail "../../transient-crypto/static/$parameter" "../static/$parameter"
                fi
              ''
              # These ZK crates inherit the workspace license. The Git vendor
              # recipe copies the crate directory and rewrites license-file
              # to LICENSE, so carry the original workspace file into it.
              + pkgs.lib.optionalString (builtins.elem name [
                "midnight-circuits-7.3.0"
                "midnight-zk-stdlib-2.4.0"
              ]) ''
                if [[ -v tree && ! -e "$out/LICENSE" ]]; then
                  install -m 444 "$tree/../LICENSE" "$out/LICENSE"
                fi
              ''
            );
          # Compact's retained CI evidence mentions Nix store paths. Import
          # its exact GitHub archive so those paths do not enter a fetchgit
          # derivation, even if the original branch has been deleted. The
          # existing NAR hash authenticates the unpacked source tree.
          fetchgit =
            source:
            if source.url == compactSource.repository && source.rev == compactSource.revision then
              let
                githubPrefix = "https://github.com/";
                slug = pkgs.lib.splitString "/" (pkgs.lib.removePrefix githubPrefix source.url);
              in
              assert pkgs.lib.hasPrefix githubPrefix source.url && builtins.length slug == 2;
              (builtins.fetchTree {
                type = "github";
                owner = builtins.elemAt slug 0;
                repo = builtins.elemAt slug 1;
                inherit (source) rev;
                narHash = source.sha256;
              }).outPath
            else
              pkgs.fetchgit source;
        };
      };
      midnightDidCompactArtifacts = pkgs.callPackage ./midnight-did-compact-artifacts.nix { };
      midnightDidLedger9Zkir = pkgs.callPackage ./midnight-did-ledger9-zkir.nix {
        midnightIdentitySource = inputs.midnight-identity-ledger9;
        zkirCompiler = inputs.midnight-zkir-ledger9.packages.${pkgs.stdenv.hostPlatform.system}.zkir;
        publicParams =
          inputs.midnight-zkir-ledger9.packages.${pkgs.stdenv.hostPlatform.system}.public-params;
      };
      cargoOutputHashes = {
        "midnight-base-crypto-1.1.1" = "sha256-vcEV7IsLsZtMH21ciGTwuUV94tc0lz6a3TBq2rifHnA=";
        "midnight-compact-runtime-0.2.0" = "sha256-5tZUO3+lb+C7eTH9Yg3K/9IHp9jCGjocBh0oOGakBks=";
        "midnight-did-domain-0.5.0" = "sha256-ny9fHIee02BJszpsPIExibAfdHCyKycMPTfUBKodrcI=";
        "midnight-proofs-0.8.2" = "sha256-zn4WN8z9q2Zxw4yOKm3ulI327CZV6UAJrhNNVIlHzWo=";
        "midnight-zkir-3.2.1" = "sha256-gVoIbElLKV+CNpqLyvDoVr8er8b8b+86b2pOvqtpfHA=";
      };
      presentationCompactArtifacts = pkgs.callPackage ./presentation-compact-artifacts.nix {
        compactMidnight = midnightDidPackages.compact-midnight;
        compactToolchain = midnightDidPackages.compact-toolchain;
        midnightCircuitParams = midnightDidPackages.midnight-circuit-params;
        midnightVcSource = inputs.midnight-verifiable-credentials;
      };
      oxidApp = buildRustPackage {
        pname = "oxid";
        version = "0.2.0";
        src = pkgs.lib.cleanSource ../..;

        cargoLock = {
          lockFile = ../../Cargo.lock;
          outputHashes = cargoOutputHashes;
        };
        cargoBuildFlags = [
          "-p"
          "oxid-app"
        ];
        cargoTestFlags = [ "--workspace" ];
        nativeBuildInputs = [ pkgs.pkg-config ] ++ linuxNativeBuildInputs;
        buildInputs = [ pkgs.openssl ] ++ linuxBuildInputs;

        # Per-push CI verifies tests once in the repository gate; the hermetic
        # re-run lives in the checked variants below, exercised by
        # `nix flake check` and the nightly workflow.
        doCheck = false;
        strictDeps = true;

        meta = {
          description = "Rust-first identity-native wallet foundation";
          homepage = "https://github.com/MediaNoxLabs/oxid";
          license = pkgs.lib.licenses.asl20;
          mainProgram = "oxid-app";
        };
      };
      brandCheck = buildRustPackage {
        pname = "oxid-brand-check";
        version = "0.2.0";
        src = pkgs.lib.cleanSource ../..;

        cargoLock = {
          lockFile = ../../Cargo.lock;
          outputHashes = cargoOutputHashes;
        };
        cargoBuildFlags = [
          "-p"
          "oxid-brand-build"
          "--bin"
          "oxid-brand-check"
        ];
        cargoTestFlags = [
          "-p"
          "oxid-brand-build"
        ];
        strictDeps = true;

        meta = {
          description = "Validated Oxid build-time brand-pack checker";
          homepage = "https://github.com/MediaNoxLabs/oxid";
          license = pkgs.lib.licenses.asl20;
          mainProgram = "oxid-brand-check";
        };
      };
      brandDirectories = pkgs.lib.filterAttrs (_name: kind: kind == "directory") (
        builtins.readDir ../../brands
      );
      brandChecks = pkgs.lib.mapAttrs' (
        name: _kind:
        pkgs.lib.nameValuePair "brand-${name}" (
          pkgs.runCommand "oxid-brand-${name}-check" { nativeBuildInputs = [ brandCheck ]; } ''
            oxid-brand-check ${../../brands}/${name}
            touch $out
          ''
        )
      ) brandDirectories;
      linuxBuildInputs = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
        pkgs.glib
        pkgs.gtk3
        pkgs.libsoup_3
        pkgs.webkitgtk_4_1
        pkgs.xdotool
      ];
      linuxNativeBuildInputs = pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
        pkgs.wrapGAppsHook3
      ];
    in
    {
      packages = {
        default = oxidApp;

        oxid-app-oxid = oxidApp;

        brand-check = brandCheck;

        headless = buildRustPackage {
          pname = "oxid-headless";
          version = "0.2.0";
          src = pkgs.lib.cleanSource ../..;

          cargoLock = {
            lockFile = ../../Cargo.lock;
            outputHashes = cargoOutputHashes;
          };
          cargoBuildFlags = [
            "-p"
            "oxid-headless"
          ];
          cargoTestFlags = [
            "-p"
            "oxid-headless"
          ];

          # See packages.default: hermetic tests run in the checked variant.
          doCheck = false;
          strictDeps = true;

          meta = {
            description = "Headless Oxid wallet flow harness";
            homepage = "https://github.com/MediaNoxLabs/oxid";
            license = pkgs.lib.licenses.asl20;
            mainProgram = "oxid-headless";
          };
        };

        presentation-compact-artifacts = presentationCompactArtifacts;

        midnight-did-compact-artifacts = midnightDidCompactArtifacts;

        midnight-did-ledger9-zkir = midnightDidLedger9Zkir;

        dioxus-cli = pkgs.dioxus-cli;

        # Pinned through flake.lock; local Maestro pilots never fetch a global CLI.
        maestro = pkgs.maestro;
      }
      // pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
        xcodegen = pkgs.xcodegen;
      };

      # The checked variants re-enable the hermetic sandbox test run that the
      # per-push package builds skip; `nix flake check` and the nightly
      # workflow build these.
      checks = {
        package = self'.packages.default.overrideAttrs (_: {
          doCheck = true;
        });
        headless = self'.packages.headless.overrideAttrs (_: {
          doCheck = true;
        });
        presentation-compact-artifacts = presentationCompactArtifacts;
        midnight-did-compact-artifacts = midnightDidCompactArtifacts;
        midnight-did-ledger9-zkir = midnightDidLedger9Zkir;
        brand-packs =
          pkgs.runCommand "oxid-brand-packs-check"
            {
              nativeBuildInputs = [ brandCheck ];
            }
            ''
              oxid-brand-check ${../../brands}
              touch $out
            '';
      }
      // brandChecks;
      formatter = pkgs.nixfmt;
    };
}
