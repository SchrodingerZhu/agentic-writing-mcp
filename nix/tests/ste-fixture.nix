# The synthetic specification PDF of the awm-ste tests, written by the
# `ste_fixture` example. It stands in for the licensed specification.
{
  lib,
  rustPlatform,
  pkg-config,
  zstd,
}:

let
  workspace = lib.importTOML ../../Cargo.toml;
in
rustPlatform.buildRustPackage {
  pname = "awm-ste-fixture";
  inherit (workspace.workspace.package) version;
  src = lib.fileset.toSource {
    root = ../..;
    fileset = lib.fileset.unions [
      ../../Cargo.toml
      ../../Cargo.lock
      ../../crates
      ../../proto
    ];
  };
  cargoLock.lockFile = ../../Cargo.lock;
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [ zstd ];
  buildPhase = ''
    runHook preBuild
    cargo run --frozen -p awm-ste --example ste_fixture -- ste-spec.pdf
    runHook postBuild
  '';
  installPhase = ''
    cp ste-spec.pdf $out
  '';
  doCheck = false;
  dontFixup = true;
}
