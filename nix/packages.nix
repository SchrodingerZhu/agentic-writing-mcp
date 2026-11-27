# Packages built from the Cargo workspace with nixpkgs' rustPlatform.
{
  lib,
  stdenv,
  rustPlatform,
  protobuf,
  pkg-config,
  makeWrapper,
  runCommand,
  applyPatches,
  pandoc,
  zstd,
  aws-lc,
  clippy,
  cacert,
  python3,
  llama-cpp,
  rocmPackages,
  # llama.cpp built with CUDA. It comes from a package set configured for
  # CUDA (see flake.nix); without it there is no CUDA worker.
  llama-cpp-cuda ? null,
  # numtide's nix-gl-host, which lets the CUDA worker find the driver of a
  # host that is not NixOS.
  nixglhost ? null,
  # AMD GPU architectures that the ROCm build compiles kernels for.
  rocmGpuTargets ? [ "gfx1151" ],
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

  # The worker. The GPU build overrides `features` with `[ "gpu" ]` and
  # `pnameSuffix`.
  awm-worker = lib.makeOverridable (
    {
      features ? [ ],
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
        meta = common.meta // {
          description = "Worker of agentic-writing-mcp";
          mainProgram = "awm-worker";
        };
      }
    )
  ) { };

  # The converter from Hugging Face checkpoints to GGUF and the quantizer,
  # both from the llama.cpp release that the workers run.
  model-tools =
    let
      inherit (llama-cpp) version;
      # Fixes for the models that GPU workers convert.
      source = applyPatches {
        name = "llama-cpp-converter-${version}";
        inherit (llama-cpp) src;
        patches = [
          ./patches/convert-deepreviewer-pre-tokenizer.patch
        ];
      };
      # The converter imports `gguf` from the `gguf-py` directory next to it,
      # so the Python environment carries only that package's dependencies.
      python = python3.withPackages (
        ps: with ps; [
          numpy
          protobuf
          pyyaml
          requests
          safetensors
          sentencepiece
          torch
          tqdm
          transformers
        ]
      );
    in
    runCommand "llama-cpp-model-tools-${version}"
      {
        nativeBuildInputs = [ makeWrapper ];
        meta = {
          description = "Converter of Hugging Face checkpoints to GGUF, and llama-quantize";
          inherit (llama-cpp.meta) homepage license;
          platforms = lib.platforms.linux;
        };
      }
      ''
        share=$out/share/llama-cpp
        mkdir -p $out/bin $share
        cp -r ${source}/convert_hf_to_gguf.py ${source}/conversion ${source}/gguf-py $share/
        # The checkpoints are local; the converter must not reach the Hub.
        makeWrapper ${python.interpreter} $out/bin/convert_hf_to_gguf \
          --add-flags $share/convert_hf_to_gguf.py \
          --set HF_HUB_OFFLINE 1
        ln -s ${lib.getExe' llama-cpp "llama-quantize"} $out/bin/llama-quantize
      '';

  # The GPU worker binary, the same for every backend.
  gpuWorkerUnwrapped = awm-worker.override {
    features = [ "gpu" ];
    pnameSuffix = "-gpu";
  };

  # The GPU worker with the `llama-server` of `llama` and the model tools on
  # PATH. `launcher` is a program that runs the worker, such as nixglhost.
  gpuWorker =
    {
      backend,
      llama,
      launcher ? null,
    }:
    let
      unwrapped = gpuWorkerUnwrapped;
      path = lib.makeBinPath [
        llama
        model-tools
      ];
      exe = "${unwrapped}/bin/awm-worker";
    in
    runCommand "awm-worker-${backend}-${unwrapped.version}"
      {
        nativeBuildInputs = [ makeWrapper ];
        passthru = { inherit unwrapped; };
        meta = unwrapped.meta // {
          description = "Worker of agentic-writing-mcp with the ${backend} backend";
        };
      }
      (
        if launcher == null then
          ''
            makeWrapper ${exe} $out/bin/awm-worker --prefix PATH : ${path}
          ''
        else
          ''
            makeWrapper ${launcher} $out/bin/awm-worker --add-flags ${exe} --prefix PATH : ${path}
          ''
      );

  awm-worker-rocm = gpuWorker {
    backend = "rocm";
    llama = llama-cpp.override {
      rocmSupport = true;
      inherit rocmGpuTargets;
    };
  };

  awm-worker-vulkan = gpuWorker {
    backend = "vulkan";
    llama = llama-cpp.override { vulkanSupport = true; };
  };

  awm-worker-cuda = gpuWorker {
    backend = "cuda";
    llama = llama-cpp-cuda;
    launcher = lib.getExe nixglhost;
  };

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
  inherit
    awm
    awm-worker
    awm-worker-vulkan
    model-tools
    ;
  checks = {
    clippy = cargoCheck "clippy" [ clippy ] ''
      cargo clippy --offline --workspace --all-targets --features awm-worker/gpu -- -D warnings
    '';
    # The HTTP clients load the system's CA certificates when they are built.
    tests = cargoCheck "tests" [ cacert ] ''
      cargo test --offline --workspace --features awm-worker/gpu
    '';
  };
}
// lib.optionalAttrs (lib.meta.availableOn stdenv.hostPlatform rocmPackages.clr) {
  inherit awm-worker-rocm;
}
// lib.optionalAttrs (llama-cpp-cuda != null && nixglhost != null) {
  inherit awm-worker-cuda;
  # Units for hosts without NixOS, which run the CUDA worker.
  user-services = lib.makeOverridable (import ./user-services.nix) {
    inherit runCommand;
    cpuWorker = awm-worker;
    gpuWorker = awm-worker-cuda;
  };
}
