{
  description = "pad-shell: a gamepad-first shell for Hyprland";

  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-26.11/nixexprs.tar.xz";

  outputs =
    { self, nixpkgs }:
    let
      pkgs = nixpkgs.legacyPackages.x86_64-linux;
    in
    {
      packages.x86_64-linux = rec {
        pad-shell = pkgs.callPackage ./nix/package.nix { };
        default = pad-shell;
        lenta = pkgs.callPackage ./nix/lenta.nix { };
        polka = pkgs.callPackage ./nix/polka.nix { };
        kadr = pkgs.callPackage ./nix/kadr.nix { };
        # For the fingerprint reader of the ROG Xbox Ally X.
        libfprint-sdcp = pkgs.callPackage ./nix/libfprint.nix { };
      };
      overlays.default = final: _: {
        pad-shell = final.callPackage ./nix/package.nix { };
      };
      nixosModules.default = import ./nix/module.nix;
    };
}
