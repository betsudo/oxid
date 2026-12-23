{
  description = "Oxid identity wallet - reproducible Rust and Dioxus environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    fenix.url = "github:nix-community/fenix";
    flake-parts.url = "github:hercules-ci/flake-parts";
    midnight-did-toolchain.url = "github:midnightntwrk/midnight-did/05b237a5e51f9c22853b424e7d4236dfa9384c24";
    midnight-verifiable-credentials = {
      url = "github:midnightntwrk/midnight-verifiable-credentials/39b1354212620b396e914b29603e6a38f2656546";
      flake = false;
    };
    # Immutable Ledger 9 DID/VC source. Release requires it on develop.
    midnight-identity-ledger9 = {
      url = "git+https://github.com/betsudo/midnight-identity?rev=70272468ad28c4d0040e03f918c9a4661f650af2&ref=develop&submodules=1";
      flake = false;
    };
    midnight-zkir-ledger9.url = "github:betsudo/midnight-zkir/13b5770a5182eb06520ded803065190e5ede3d47";
  };

  outputs =
    inputs@{ flake-parts, ... }:
    flake-parts.lib.mkFlake { inherit inputs; } {
      imports = [
        ./nix/packages
        ./nix/devshells
      ];
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
    };
}
