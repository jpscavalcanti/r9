# Rust project shell. `direnv allow` once, then VSCodium finds the toolchain.
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        # rustup (not nixpkgs rustc/cargo): xtask calls `rustup` and relies on
        # rust-toolchain.toml selecting the pinned nightly + bare-metal targets.
        # rust-analyzer comes first so it wins over rustup's proxy.
        packages = with pkgs; [
          rust-analyzer
          rustup
          irust
        ];

        # mkShell's stdenv exports OBJCOPY=objcopy (GNU, host-only), which
        # overrides xtask's llvm-objcopy and can't read aarch64/riscv64 ELFs.
        shellHook = ''
          unset OBJCOPY
        '';
      };
    };
}
