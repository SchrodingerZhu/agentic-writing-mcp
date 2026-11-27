# Packages built from the Cargo workspace with nixpkgs' rustPlatform.
{
  lib,
  rustPlatform,
  protobuf,
  pkg-config,
  makeWrapper,
  pandoc,
  zstd,
  aws-lc,
  clippy,
}:

let
  workspace = lib.importTOML ../Cargo.toml;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../proto
    ];
  };

  # Attributes shared by every derivation built from the workspace.
  common = {
    inherit src;
    inherit (workspace.workspace.package) version;
    cargoLock.lockFile = ../Cargo.lock;
    nativeBuildInputs = [
      protobuf
      pkg-config
    ];
    # The result cache compresses its disk tier with zstd. The HTTP clients
    # of GPU workers use rustls with AWS-LC, which nixpkgs links from the
    # system instead of building it.
    buildInputs = [
      zstd
      aws-lc
    ];
    env.PROTOC = lib.getExe protobuf;
    # The workspace tests run once, in `checks.tests`.
    doCheck = false;
    meta = {
      homepage = workspace.workspace.package.repository;
      license = with lib.licenses; [
        mit
        asl20
      ];
      platforms = lib.platforms.linux;
    };
  };

  awm = rustPlatform.buildRustPackage (
    common
    // {
      pname = "awm";
      cargoBuildFlags = [
        "-p"
        "awm-cli"
      ];
      nativeBuildInputs = common.nativeBuildInputs ++ [ makeWrapper ];
      # Paper reviews convert LaTeX and Markdown with pandoc.
      postInstall = ''
        wrapProgram $out/bin/awm --prefix PATH : ${lib.makeBinPath [ pandoc ]}
      '';
      meta = common.meta // {
        description = "Server, gateway, CLI and MCP server of agentic-writing-mcp";
        mainProgram = "awm";
      };
    }
  );

  # The worker. GPU variants override `features` (for example
  # `[ "gpu" "link" ]`), `llama-cpp` with the matching backend, and
  # `pnameSuffix`.
  awm-worker = lib.makeOverridable (
    {
      features ? [ ],
      llama-cpp ? null,
      pnameSuffix ? "",
    }:
    rustPlatform.buildRustPackage (
      common
      // {
        pname = "awm-worker${pnameSuffix}";
        cargoBuildFlags = [
          "-p"
          "awm-worker"
        ]
        ++ lib.optionals (features != [ ]) [
          "--features"
          (lib.concatStringsSep "," features)
        ];
        nativeBuildInputs =
          common.nativeBuildInputs ++ lib.optionals (llama-cpp != null) [ rustPlatform.bindgenHook ];
        buildInputs = common.buildInputs ++ lib.optionals (llama-cpp != null) [ llama-cpp ];
        env =
          common.env
          // lib.optionalAttrs (llama-cpp != null) {
            LLAMA_CPP_INCLUDE = "${lib.getDev llama-cpp}/include";
            LLAMA_CPP_LIB = "${lib.getLib llama-cpp}/lib";
          };
        meta = common.meta // {
          description = "Worker of agentic-writing-mcp";
          mainProgram = "awm-worker";
        };
      }
    )
  ) { };

  # Runs `command` in the workspace with the vendored dependencies, for
  # checks that produce no output.
  cargoCheck =
    name: tools: command:
    rustPlatform.buildRustPackage (
      common
      // {
        pname = "awm-${name}";
        nativeBuildInputs = common.nativeBuildInputs ++ tools;
        auditable = false;
        buildPhase = ''
          runHook preBuild
          ${command}
          runHook postBuild
        '';
        installPhase = "touch $out";
      }
    );
in
{
  inherit awm awm-worker;

  checks = {
    clippy = cargoCheck "clippy" [ clippy ] ''
      cargo clippy --offline --workspace --all-targets --features awm-worker/gpu -- -D warnings
    '';
    tests = cargoCheck "tests" [ ] ''
      cargo test --offline --workspace --features awm-worker/gpu
    '';
  };
}
