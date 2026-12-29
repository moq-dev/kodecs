#!/usr/bin/env bash
# Run in the interop development shell. Use only conformance bitstreams
# and binary oracles. Neither code nor test data is vendored from FATE.
set -euo pipefail
cd "$(dirname "$0")/.."
export AAC_VECTORS=$PWD/.tmp/vectors
mkdir -p "$AAC_VECTORS"
version=$(ffmpeg -version)
[[ $version == "ffmpeg version 9.0"* ]] || { echo "requires FFmpeg 9.0" >&2; exit 1; }
while read -r digest name; do
    file=$AAC_VECTORS/$name
    if [[ ! -f $file ]]; then
        curl -fsS "https://fate-suite.ffmpeg.org/aac/$name" -o "$file.part"
        echo "$digest  $file.part" | sha256sum -c -
        mv "$file.part" "$file"
    fi
    echo "$digest  $file" | sha256sum -c -
    if [[ $file == *.mp4 ]]; then
        ffmpeg -nostdin -v error -xerror -y -i "$file" -c copy -f adts "${file%.mp4}.aac"
        # Preserve the explicit sampling rate when building the oracle.
        ffmpeg -nostdin -v error -xerror -y -i "$file" -f f32le "${file%.mp4}.f32"
    fi
done <<'VECTORS'
7e7c0390c950eda21775d1a193e05ee703257bed85602884e7d30a8b3c65be90  al_sbr_cm_48_2.mp4
30e39d88a75e0193d1f3a2cf1c4f15e151f96a86d27dd975ac0508a9871af264  al_sbr_hq_cm_48_2.s16
c49bf6c206e015b26f34d109693ac11e2434edebc321462c75b254d27a49ccf5  al_sbr_cm_48_5.1.mp4
1831f4cf3ef40434d2a332b7c9b4ec42f76cc8d2c6d388057b3502cd4cfb77b7  al_sbr_hq_cm_48_5.1.s16
d0b286c5f9bdb47ee1722ab64775cc507de27744c6a21143ce41fc7410cdbceb  al_sbr_sr_48_2_fsaac48.mp4
701c77b384ec8261dea54ef65632e3db7405366f73c70d1bb7827e993240c8a0  al_sbr_hq_sr_48_2_fsaac48.s16
f5b3271f340162096a153a87e8b67c7e1b69f5c3198a6c6e525daa86ca548bb9  al_sbr_ps_04_new.mp4
3079ef561ce89d44b4288c8889ffc36e53eb46c25790e4fc2ac044bbf1d1743b  al_sbr_ps_04_ur.s16
19d241d01cc3490a133ade50f3dec58d2872ada855cf0d0f954102e774cd9841  al_sbr_ps_06_new.mp4
740ea4371031c220c6df7d86c7cf3a412d20e032da420f918c601a438c57bdb7  al_sbr_ps_06_ur.s16
VECTORS
cargo test --locked --release -p kodecs-aac-harness --test he -- --ignored --nocapture
target=wasm32-unknown-unknown
dir=${CARGO_TARGET_DIR:-target}/$target/release
RUSTFLAGS="-C target-feature=+simd128" cargo build --locked --release -p kodecs-aac --target "$target"
rustc --edition 2024 -O --target "$target" -C target-feature=+simd128 \
    --extern kodecs_aac="$dir/libkodecs_aac.rlib" -L "dependency=$dir/deps" \
    -L "dependency=${CARGO_TARGET_DIR:-target}/release/deps" \
    kodecs-aac-harness/web/conformance.rs -o .tmp/he.wasm
node -e "$(cat kodecs-aac-harness/web/run.cjs)" .tmp/he.wasm
echo "HE-AAC wasm32 +simd128 passed"
