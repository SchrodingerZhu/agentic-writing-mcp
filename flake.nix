{
  description = "Asynchronous writing-quality checks for coding agents, served over MCP";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    nix-gl-host = {
      url = "github:numtide/nix-gl-host";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      nix-gl-host,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      # NVIDIA GPU architectures that the CUDA build compiles kernels for.
      cudaCapabilities = [ "12.1" ];

      build =
        pkgs:
        let
          inherit (pkgs.stdenv.hostPlatform) system;
          cudaPkgs = import nixpkgs {
            inherit system;
            config = {
              allowUnfree = true;
              cudaSupport = true;
              inherit cudaCapabilities;
            };
          };
        in
        pkgs.callPackage ./nix/packages.nix {
          llama-cpp-cuda = cudaPkgs.llama-cpp.override { cudaPackages = cudaPkgs.cudaPackages_13_2; };
          nixglhost = nix-gl-host.packages.${system}.default;
        };
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          built = build pkgs;
        in
        pkgs.lib.filterAttrs (_: pkgs.lib.isDerivation) built // { default = built.awm; }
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
        // pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
          cluster = pkgs.testers.runNixOSTest (import ./nix/tests/cluster.nix self);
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
