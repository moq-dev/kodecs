#!/usr/bin/env bash
# Run in the interop development shell (`nix develop .#interop`). Check the encoder
# against FFmpeg, and then the decoder. Pin the ISO/IEC 14496-26 streams before passing
# them to FFmpeg. No fixtures need to be installed on the build host.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$PWD/.tmp/vectors
mkdir -p "$out"
version=$(ffmpeg -version)
[[ $version == "ffmpeg version 9.0"* ]] || { echo "requires FFmpeg 9.0" >&2; exit 1; }
cargo test --locked --release -p kodecs-aac-harness --test encode -- --ignored --nocapture
while read -r digest file; do
    if [[ ! -f $out/$file ]]; then
        curl -fsS "https://fate-suite.ffmpeg.org/aac/$file" -o "$out/$file.part"
        echo "$digest  $out/$file.part" | sha256sum -c -
        mv "$out/$file.part" "$out/$file"
    fi
    echo "$digest  $out/$file" | sha256sum -c -
    if [[ $file == *.mp4 ]]; then
        ffmpeg -nostdin -v error -xerror -y -i "$out/$file" -c copy -f adts "$out/${file%.mp4}.aac"
    fi
done <<'VECTORS'
e98388671459a44e499e3ddbfb93ffb9bc027bb4a434dbba9ee9a918600dfebf  al04_44.mp4
cb322e5b75b3ef3a5e421f030521ed81028dc73d565f5250df3928b86c389de4  al05_44.mp4
c7c36aa972bea86c09bde15360866a60f014523291346857236b8ed7e0f932d1  al06_44.mp4
90c75d790c78c2eed70bf76d5ffa7ec1d1a04613f8e9ded6daf9f2ca30c7cc0a  al07_96.mp4
9d26cd8f1066385b06f6e53f6cf2c85e2d3eb72c970e1ae50f0d46d1c1a3bc18  al17_44.mp4
4730cf09e9b599f5376fa398e9901876b527114e08b4b857d80270375de85e21  al18_44.mp4
1c4a9035d5863e0be61aea7fdb3171d2820274e21aac37225cb5dfc5555f3758  al04_44.s16
75810beda6069fa7fdef1c23887d580f570bb3e5d79cbae05b2b4edd47640b3c  al05_44.s16
d34ce905bf224e509f23c8034ff29288fd474fc2ff62b3986b973e617bea03f4  al06_44_reorder.s16
f8905842c7b5b6064881d127bb0b4198c7cba1a03863c91818b96f5f854658f2  al17_44.s16
12fe444859ba35f925aba4edd54ce2ab158e16e66f491b51b732f0fe6e13b731  al18_44.s16
VECTORS
# al07_96 signals coupling. Exercise 96 kHz surround independently, with
# distinct channel frequencies so reordering cannot pass accidentally.
for layout in 5.1 7.1; do
    tones='sin(2*PI*440*t)|sin(2*PI*530*t)|sin(2*PI*621*t)|sin(2*PI*52*t)|sin(2*PI*714*t)|sin(2*PI*870*t)'
    if [[ $layout == 7.1 ]]; then tones+='|sin(2*PI*971*t)|sin(2*PI*1052*t)'; fi
    ffmpeg -nostdin -v error -xerror -y -f lavfi -i "aevalsrc=$tones:s=96000:d=0.25:c=$layout" \
        -c:a aac -aac_pce 1 -aac_pns 0 -b:a 512k -f adts "$out/$layout.aac"
done
# Speech with noise substitution in some bands, and quantized lines in the others.
cp kodecs-aac-harness/data/speech.aac "$out/speech.aac"
for name in al04_44 al05_44 al06_44 al17_44 al18_44 speech 5.1 7.1; do
    ffmpeg -nostdin -v error -xerror -y -i "$out/$name.aac" -c:a pcm_f32le -f f32le "$out/$name.f32"
done
AAC_VECTORS="$out" cargo test --locked --release -p kodecs-aac-harness --test vectors -- --ignored --nocapture
