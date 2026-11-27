{
  description = "Asynchronous writing-quality checks for coding agents, served over MCP";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      build = pkgs: pkgs.callPackage ./nix/packages.nix { };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          built = build pkgs;
        in
        {
          inherit (built) awm awm-worker;
          default = built.awm;
        }
      );

      checks = forAllSystems (
        pkgs:
        let
          built = build pkgs;
        in
        built.checks
        // {
          inherit (built) awm awm-worker;
          fmt = pkgs.runCommand "awm-fmt" { nativeBuildInputs = [ pkgs.rustfmt ]; } ''
            cd ${./.}
            find crates -name '*.rs' -print0 | xargs -0 rustfmt --check --edition 2024
            touch $out
          '';
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          inherit (pkgs) llama-cpp;
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              rustc
              cargo
              clippy
              rustfmt
              rust-analyzer
              protobuf
              pkg-config
              rustPlatform.bindgenHook
              llama-cpp
              (lib.getDev llama-cpp)
              pandoc
              zstd
            ];
            PROTOC = pkgs.lib.getExe pkgs.protobuf;
            LLAMA_CPP_INCLUDE = "${pkgs.lib.getDev llama-cpp}/include";
            LLAMA_CPP_LIB = "${pkgs.lib.getLib llama-cpp}/lib";
          };
        }
      );

      nixosModules.default = import ./nix/module.nix self;
    };
}
