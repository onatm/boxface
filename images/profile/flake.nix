{
  description = "The nixpkgs and Home Manager every profile is pinned to: flake.lock is the catalog's flake_lock";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/7c8764b7c7b09b34f632464276218ef9090eaa11";
    home-manager = {
      url = "github:nix-community/home-manager/db7d5e2332710f5abb088f6b5de927d7f9511b35";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { ... }: { };
}
