#!/usr/bin/env bash
set -euo pipefail

# This is deliberately a script rather than a workspace member. Size probes are diagnostic
# artifacts for bench-report and must never become part of a published crate or normal CI.
root=$(git rev-parse --show-toplevel)
output=${1:?usage: bench-size.sh OUTPUT.json [--check]}
check_only=${2:-}
[[ -z $check_only || $check_only == --check ]] || { echo "bench-size: unknown mode $check_only" >&2; exit 2; }
mkdir -p "$root/.tmp"
work=$(mktemp -d "$root/.tmp/bench-size.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"

# Cargo prunes the lock to what each probe uses, so every manifest starts from the workspace's
# full one to keep its pinned versions.
pin_versions() { cp "$root/Cargo.lock" "$work/Cargo.lock"; }

write_manifest() {
	local dependency=${1:-}
	cat >"$work/Cargo.toml" <<EOF_MANIFEST
[package]
name = "kodecs-size-probe"
version = "0.0.0"
edition = "2024"

[profile.release]
strip = "symbols"

[dependencies]
$dependency

[workspace]
[[bin]]
name = "probe"
path = "src/main.rs"
EOF_MANIFEST
	pin_versions
}

if [[ $check_only == --check ]]; then
	target="${CARGO_TARGET_DIR:-$root/target}/bench-size"
else
	# Keep measured binaries private so concurrent runs cannot overwrite them before stat.
	target="$work/target"
	write_manifest
	echo 'fn main() {}' >"$work/src/main.rs"
	cargo build --quiet --release --manifest-path "$work/Cargo.toml" --target-dir "$target"
	empty_size=$(stat -c '%s' "$target/release/probe")
fi

json_rows=()
probe() {
	local name=$1 package=$2 features=$3 source=$4
	write_manifest "$package = { path = \"$root/$package\", default-features = false, features = [$features] }"
	printf '%s\n' "$source" >"$work/src/main.rs"
	if [[ $check_only == --check ]]; then
		cargo check --quiet --release --manifest-path "$work/Cargo.toml" --target-dir "$target"
		return
	fi
	cargo build --quiet --release --manifest-path "$work/Cargo.toml" --target-dir "$target"
	local binary="$target/release/probe"
	local bytes
	bytes=$(stat -c '%s' "$binary")
	json_rows+=("{\"name\":\"$name\",\"bytes\":$bytes,\"delta_over_empty\":$((bytes-empty_size))}")
}

# This is a small Main-profile stream from kodecs-h264's order regression. The decode probes
# feed its real NAL units to Decoder, so LLVM cannot discard the decoder implementation.
h264_stream='00000001674d002888894213602d41804190000003001000000303c0da08846a0000000168ee3c800000000165b8008001fffec5f26ffc0a56b8d892591994f1a3347cead56ce912f5498694fd90b7196b60367f5bf4e048b08e080351e285fd48e151e0ce3543100a8a8da5ae8fc7080000000121e0042087ffa92f80d1c85d0f4dba524339e599ee93f90ae00000000121e0080107ffa92f80f95938bb77c00000000121e00c0187ffa92f80d1c85d0f4dba524339e599ee93f90ae00000000121e0100207ffa92f80f95938bb77c0'
h264_syntax=$(cat <<RS
fn main() {
    use kodecs_h264::{Parser, Unit};
    let bytes: Vec<u8> = (0.."$h264_stream".len()).step_by(2)
        .map(|i| u8::from_str_radix(&"$h264_stream"[i..i + 2], 16).unwrap()).collect();
    let mut stream = bytes.as_slice();
    let mut parser = Parser::new(bytes.len());
    let mut units = 0usize;
    while let Some(unit) = parser.next(&mut stream).unwrap() {
        units += usize::from(matches!(unit, Unit::Slice { .. }));
        std::hint::black_box(unit);
    }
    std::hint::black_box(units);
}
RS
)
probe h264-syntax kodecs-h264 '' "$h264_syntax"

h264_decode=$(cat <<RS
fn main() {
    use kodecs_h264::{split_annex_b, Decoder};
    let bytes: Vec<u8> = (0.."$h264_stream".len()).step_by(2)
        .map(|i| u8::from_str_radix(&"$h264_stream"[i..i + 2], 16).unwrap()).collect();
    let mut stream = bytes.as_slice();
    let max_bytes = bytes.len();
    let mut decoder = Decoder::new();
    let mut pictures = 0usize;
    let mut tag = 0u64;
    while let Some(nal) = split_annex_b(&mut stream, max_bytes).unwrap() {
        decoder.unit(tag).finish_with(nal).unwrap();
        tag += 1;
        while decoder.next_picture().is_some() { pictures += 1; }
    }
    assert_eq!(decoder.flush(), None);
    while decoder.next_picture().is_some() { pictures += 1; }
    std::hint::black_box(pictures);
}
RS
)
probe h264-decode kodecs-h264 '"decode"' "$h264_decode"

h264_roundtrip=$(cat <<'RS'
fn main() {
    use kodecs_h264::{Decoder, Encoder, PlaneRef, Yuv420, encode, split_annex_b};
    const WIDTH: usize = 16;
    const HEIGHT: usize = 16;
    let config = encode::Config::new(WIDTH as u32, HEIGHT as u32, (30, 1));
    let mut encoder = Encoder::new(config).unwrap();
    let y = [96u8; WIDTH * HEIGHT];
    let cb = [128u8; WIDTH * HEIGHT / 4];
    let cr = [128u8; WIDTH * HEIGHT / 4];
    let input = Yuv420 {
        y: PlaneRef { data: &y, stride: WIDTH, width: WIDTH, height: HEIGHT },
        cb: PlaneRef { data: &cb, stride: WIDTH / 2, width: WIDTH / 2, height: HEIGHT / 2 },
        cr: PlaneRef { data: &cr, stride: WIDTH / 2, width: WIDTH / 2, height: HEIGHT / 2 },
    };
    let mut stream = Vec::new();
    encoder.encode(input, false, &mut stream).unwrap();
    let mut decoder = Decoder::new();
    let mut incoming = stream.as_slice();
    let max_bytes = stream.len();
    let mut pictures = 0usize;
    while let Some(nal) = split_annex_b(&mut incoming, max_bytes).unwrap() {
        decoder.unit(0).finish_with(nal).unwrap();
        while decoder.next_picture().is_some() { pictures += 1; }
    }
    assert_eq!(decoder.flush(), None);
    while decoder.next_picture().is_some() { pictures += 1; }
    std::hint::black_box((stream.len(), pictures));
}
RS
)
probe h264-decode-encode kodecs-h264 '"encode"' "$h264_roundtrip"

# A non-silent, real 20 ms Opus packet generated by kodecs-opus's encoder. Keeping the packet
# literal makes the decode-only probe contain no encoder code.
opus_packet='0xf8, 0x9f, 0xe1, 0x86, 0x67, 0x49, 0x9d, 0x62, 0xe7, 0xeb, 0xab, 0x2a, 0xb5, 0xcd, 0xc7, 0x49, 0xff, 0x26, 0x72, 0x79, 0x27, 0xa9, 0xba, 0xcc, 0xf3, 0xcc, 0xd1, 0xca, 0x5d, 0x34, 0x36, 0x87, 0x49, 0x5a, 0x01, 0xd0, 0xe7, 0xd9, 0x8c, 0x33, 0x1f, 0x48, 0xfb, 0x42, 0x78, 0x66, 0x7b, 0x6c, 0xff, 0xc2, 0xd1, 0x29, 0x72, 0x28, 0xac, 0x5e, 0xd1, 0x09, 0xd7, 0x2f, 0x69, 0x04, 0x62, 0x05, 0x44, 0x7e, 0xbd, 0xff, 0x86, 0x00, 0x5c, 0xb1, 0x0f, 0x35, 0xa0, 0x78, 0xa6, 0x11, 0x82, 0x52, 0x51, 0x35, 0x5f, 0x0c, 0x8d, 0x37, 0xe7, 0x4c, 0x83, 0x33, 0x3b, 0x44, 0x39, 0xf4, 0x44, 0x39, 0xf4, 0xff, 0x7d, 0xdf, 0x7a, 0xa4, 0x4a, 0xbe, 0x2b, 0xfc, 0x8e, 0x93, 0x50, 0xd7, 0xc0, 0x0a, 0x90, 0xc7, 0xd8, 0x60, 0xc9, 0xda, 0x4f, 0x32, 0x16, 0xda, 0xed, 0xea, 0x95, 0x41, 0x8c, 0x0b, 0x4b, 0x5f, 0x60, 0xa6, 0xb1, 0x23, 0x6a, 0x5d, 0xb7, 0xc3, 0x3e, 0x88, 0x5a, 0x98, 0x5d, 0xee, 0xb2, 0xe5, 0x65, 0x7c, 0x1a, 0x38, 0x76, 0x6f, 0xa6, 0xd4, 0xfa, 0x28, 0xbb, 0x41, 0xe3, 0xfe, 0x09, 0x81, 0x23, 0xf8, 0x2f, 0xbc, 0x0e, 0x56, 0x8d, 0xe8, 0xa4, 0x12, 0x01, 0x64, 0xd8, 0x87, 0x30, 0x6c, 0x19, 0x3e, 0x2c, 0x04, 0x15, 0x9c, 0x47, 0xbe'
opus_decode=$(cat <<RS
fn main() {
    let packet = [$opus_packet];
    let mapping = kodecs_opus::Mapping::mono();
    let mut decoder = kodecs_opus::Decoder::new(kodecs_opus::SampleRate::Hz48000, &mapping).unwrap();
    let mut pcm = [0i16; 960];
    let samples = decoder.decode(&packet, &mut pcm).unwrap();
    std::hint::black_box((samples, pcm[0]));
}
RS
)
probe opus-decode kodecs-opus '' "$opus_decode"

opus_roundtrip=$(cat <<'RS'
fn main() {
    let pcm: Vec<i16> = (0..960).map(|i| ((i as f32 * 0.1).sin() * 12000.0) as i16).collect();
    let mut encoder = kodecs_opus::Encoder::new(kodecs_opus::SampleRate::Hz48000, kodecs_opus::Channels::Mono, kodecs_opus::Application::Audio).unwrap();
    let mut packet = [0u8; 4000];
    let length = encoder.encode(&pcm, &mut packet).unwrap();
    let mapping = kodecs_opus::Mapping::mono();
    let mut decoder = kodecs_opus::Decoder::new(kodecs_opus::SampleRate::Hz48000, &mapping).unwrap();
    let mut decoded = [0i16; 960];
    let samples = decoder.decode(&packet[..length], &mut decoded).unwrap();
    std::hint::black_box((length, samples, decoded[0]));
}
RS
)
probe opus-decode-encode kodecs-opus '' "$opus_roundtrip"

if [[ $check_only == --check ]]; then
	echo 'bench-size: Rust probe compile checks passed' >&2
	exit 0
fi

lib_rows=()
add_library() {
	local name=$1 path=$2
	[[ -n $path && -f $path ]] || { echo "bench-size: required library $name is missing ($path)" >&2; exit 1; }
	local text_bytes
	text_bytes=$(size "$path" | awk 'NR == 2 { print $1 }')
	[[ $text_bytes =~ ^[0-9]+$ ]] || { echo "bench-size: cannot read text size for $path" >&2; exit 1; }
	lib_rows+=("{\"name\":\"$name\",\"text_bytes\":$text_bytes,\"path\":\"$(readlink -f "$path")\"}")
}
add_library openh264 "${KODECS_OPENH264:-}"
add_library libavcodec "$(pkg-config --variable=libdir libavcodec 2>/dev/null || true)/libavcodec.so"
add_library x264 "$(pkg-config --variable=libdir x264 2>/dev/null || true)/libx264.so"

# kodecs-opus-harness's build script builds libopus in its OUT_DIR, which Cargo reports even when
# the build is already fresh.
libopus_path=${KODECS_LIBOPUS_1_6_1:-}
if [[ -z $libopus_path ]]; then
	libopus_path=$(cargo build --release --locked --manifest-path "$root/Cargo.toml" -p kodecs-opus-harness --message-format=json |
		jq -r 'select(.reason == "build-script-executed" and (.package_id | contains("kodecs-opus-harness"))) | .out_dir')/opus-1.6.1/libopus-1.6.1.so
fi
add_library libopus-1.6.1 "$libopus_path"

wasm_status=available
wasm_rows=()
	cat >"$work/Cargo.toml" <<EOF_WASM
[package]
name = "kodecs-size-wasm"
version = "0.0.0"
edition = "2024"
autobins = false
[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
strip = "symbols"
[lib]
crate-type = ["cdylib"]
[workspace]
[dependencies]
kodecs-h264 = { path = "$root/kodecs-h264", default-features = false, features = ["decode"] }
EOF_WASM
	cat >"$work/src/lib.rs" <<RS
use kodecs_h264::{split_annex_b, Decoder};

#[unsafe(no_mangle)]
pub extern "C" fn kodecs_size_probe() -> usize {
    let bytes: Vec<u8> = (0.."$h264_stream".len()).step_by(2)
        .map(|i| u8::from_str_radix(&"$h264_stream"[i..i + 2], 16).unwrap()).collect();
    let mut stream = bytes.as_slice();
    let max_bytes = bytes.len();
    let mut decoder = Decoder::new();
    let mut pictures = 0;
    while let Some(nal) = split_annex_b(&mut stream, max_bytes).unwrap() {
        decoder.unit(0).finish_with(nal).unwrap();
        while decoder.next_picture().is_some() { pictures += 1; }
    }
    let _ = decoder.flush();
    pictures
}
RS
	pin_versions
	cargo build --quiet --release --lib --manifest-path "$work/Cargo.toml" --target wasm32-unknown-unknown --target-dir "$target"
	wasm="$target/wasm32-unknown-unknown/release/kodecs_size_wasm.wasm"
	wasm_opt_input="$wasm"
	if command -v wasm-opt >/dev/null; then
		wasm_opt="$work/optimized.wasm"
		wasm-opt -Oz --enable-bulk-memory-opt "$wasm" -o "$wasm_opt"
		wasm_opt_input="$wasm_opt"
		wasm_rows+=("{\"name\":\"wasm-opt-Oz\",\"bytes\":$(stat -c '%s' "$wasm_opt")}")
	fi
	wasm_rows+=("{\"name\":\"wasm-raw\",\"bytes\":$(stat -c '%s' "$wasm")}")
	for compressor in brotli gzip; do
		if command -v "$compressor" >/dev/null; then
			compressed="$work/$compressor.wasm"
			if [[ $compressor == brotli ]]; then brotli -q 11 -c "$wasm_opt_input" >"$compressed"; else gzip -9 -c "$wasm_opt_input" >"$compressed"; fi
			wasm_rows+=("{\"name\":\"wasm-$compressor\",\"bytes\":$(stat -c '%s' "$compressed")}")
		fi
	done

join() { local IFS=,; printf '%s' "$*"; }
printf '{"schema_version":1,"empty_binary_bytes":%s,"rows":[%s],"shared_libraries":[%s],"wasm":{"status":"%s","rows":[%s]}}\n' \
	"$empty_size" "$(join "${json_rows[@]}")" "$(join "${lib_rows[@]}")" "$wasm_status" "$(join "${wasm_rows[@]}")" >"$output"
