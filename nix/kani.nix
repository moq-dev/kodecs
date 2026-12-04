# Kani, which `just kani` runs over kodecs-h264's scalar kernel proofs.
#
# Kani's release bundle holds CBMC and a kani-compiler linked against one exact nightly's
# librustc_driver; `cargo kani setup` would unpack it into ~/.kani and install that nightly
# with rustup. This lays the bundle out the same way in the store, with the nightly beside it
# as `toolchain`. Bump `version` and `toolchain` together: the bundle's
# rust-toolchain-version file names the nightly.
{
  pkgs,
  rust-bin,
}:
let
  version = "0.68.0";
  toolchain = rust-bin.nightly."2026-08-21".minimal.override {
    extensions = [
      "rustc-dev"
      "rust-src"
      "llvm-tools"
    ];
  };
  assets = {
    x86_64-linux = {
      name = "x86_64-unknown-linux-gnu";
      hash = "sha256-VHeWwkuZg+JVP4ZXU3Svwp4Px8cZRhIIOhmoMWrIkSQ=";
    };
  };
  asset =
    assets.${pkgs.stdenv.hostPlatform.system}
      or (throw "kani.nix packages Kani for x86_64 Linux only, which the merge queue runs");
in
pkgs.stdenv.mkDerivation {
  pname = "kani";
  inherit version;
  src = pkgs.fetchzip {
    url = "https://github.com/model-checking/kani/releases/download/kani-${version}/kani-${version}-${asset.name}.tar.gz";
    inherit (asset) hash;
  };
  nativeBuildInputs = [
    pkgs.autoPatchelfHook
    pkgs.makeWrapper
  ];
  buildInputs = [
    toolchain
    pkgs.stdenv.cc.cc.lib
    pkgs.zlib
  ];
  # kani-driver finds its bundle from its own path, as `cargo kani setup` leaves it.
  installPhase = ''
    runHook preInstall
    home=$out/libexec/kani-${version}
    mkdir -p $home $out/bin
    cp -r . $home
    ln -s ${toolchain} $home/toolchain
    # It runs CBMC's tools, and `cargo metadata` runs rustc, from PATH.
    for bin in cargo-kani kani; do
      makeWrapper $home/bin/kani-driver $out/bin/$bin --argv0 $bin \
        --prefix PATH : $home/bin:${toolchain}/bin
    done
    runHook postInstall
  '';
  passthru = { inherit toolchain; };
}
