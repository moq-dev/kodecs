#!/usr/bin/env bash
set -euo pipefail

# This is deliberately a script rather than a workspace member. Size probes are diagnostic
# artifacts for bench-report and Nightly's size gate, and never part of a published crate.
#
# --check-budgets skips the reference libraries, writes the measured sizes to OUTPUT.json, and fails
# if any probe exceeds its ceiling in size-budgets.json or either lists one the other does not.
root=$(git rev-parse --show-toplevel)
output=${1:?usage: bench-size.sh OUTPUT.json [--check-budgets]}
mode=${2:-}
[[ -z $mode || $mode == --check-budgets ]] || { echo "bench-size: unknown mode $mode" >&2; exit 2; }
budgets="$root/scripts/size-budgets.json"
arch=$(uname -m)
if [[ $mode == --check-budgets ]]; then
	# Fail before minutes of builds rather than after them.
	jq -e --arg arch "$arch" '.native[$arch] and .wasm' "$budgets" >/dev/null ||
		{ echo "bench-size: $budgets has no native budgets for $arch" >&2; exit 1; }
fi
mkdir -p "$root/.tmp"
work=$(mktemp -d "$root/.tmp/bench-size.XXXXXX")
trap 'kill $(jobs -p) 2>/dev/null || true; wait; rm -rf "$work"' EXIT
mkdir "$work/rows"

# Group probes into three Cargo workspaces (native release-strip, wasm32 scalar -Oz, and
# wasm32 +simd128 -Oz) so shared dependencies and host proc-macros compile once per target/profile
# instead of once per probe.
cpus=${QUEST_WORKERS:-$(nproc)}
workspace_jobs=${CARGO_BUILD_JOBS:-$((cpus > 4 ? (cpus + 2) / 3 : cpus))}
pids=()
finish() {
	local pid
	for pid in "${pids[@]}"; do wait "$pid"; done
	pids=()
}

# Print a path dependency on a workspace crate with the given features.
dependency() {
	echo "$1 = { path = \"$root/$1\", default-features = false, features = [$2] }"
}

init_workspace() {
	local dir=$1 profile=$2
	mkdir -p "$dir/crates"
	cat >"$dir/Cargo.toml" <<EOF_WORKSPACE
[workspace]
resolver = "3"
members = ["crates/*"]

$profile
EOF_WORKSPACE
	# Cargo prunes the lock to what a workspace uses, so each workspace starts from the
	# repository's full lock to keep its pinned versions.
	cp "$root/Cargo.lock" "$dir/Cargo.lock"
}

init_workspace "$work/native" '[profile.release]
strip = "symbols"'
init_workspace "$work/wasm-scalar" '[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
strip = "symbols"'
init_workspace "$work/wasm-simd128" '[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
strip = "symbols"'

declare -A native_batch_feat
native_batches=()
add_native() {
	local name=$1 crate=$2 features=$3 dependency=$4 source=$5 dir="$work/native/crates/$1"
	mkdir -p "$dir/src"
	cat >"$dir/Cargo.toml" <<EOF_MANIFEST
[package]
name = "kodecs-size-native-$name"
version = "0.0.0"
edition = "2024"

[dependencies]
$dependency

[[bin]]
name = "probe-$name"
path = "src/main.rs"
EOF_MANIFEST
	printf '%s\n' "$source" >"$dir/src/main.rs"
	local idx=0
	if [[ -n $crate ]]; then
		while [[ -n ${native_batch_feat[$idx:$crate]+set} && ${native_batch_feat[$idx:$crate]} != "$features" ]]; do
			idx=$((idx + 1))
		done
		native_batch_feat[$idx:$crate]=$features
	fi
	native_batches[$idx]="${native_batches[$idx]:-} -p kodecs-size-native-$name"
}

native=()
probe() {
	native+=("$1")
	add_native "$1" "$2" "$3" "$(dependency "$2" "$3")" "$4"
}
add_native empty '' '' '' 'fn main() {}'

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

# The first access unit of main_64x64_weightp_8f.h265, without its prefix SEI.
h265_stream='00000140010c01ffff01600000030090000003000003001e95900900000142010101600000030090000003000003001ea020810596564924caf0168080000003008000000f040000014401c172b622400000012801af0860f929e3ffecb5958ba0'
h265_input=$(cat <<RS
    let bytes: Vec<u8> = (0.."$h265_stream".len()).step_by(2)
        .map(|i| u8::from_str_radix(&"$h265_stream"[i..i + 2], 16).unwrap()).collect();
RS
)
h265_syntax=$(cat <<RS
fn main() {
    use kodecs_h265::{Parser, Unit};
$h265_input
    let mut stream = bytes.as_slice();
    let mut parser = Parser::new(bytes.len());
    let mut slices = 0usize;
    while let Some(unit) = parser.next(&mut stream).unwrap() {
        slices += usize::from(matches!(unit, Unit::Slice { .. }));
        std::hint::black_box(unit);
    }
    assert_eq!(slices, 1);
}
RS
)
probe h265-syntax kodecs-h265 '' "$h265_syntax"

h265_decode=$(cat <<RS
fn main() {
$h265_input
    let mut decoder = kodecs_h265::Decoder::new();
    assert_eq!(decoder.decode_access_unit(&bytes, 0).unwrap().lost, None);
    decoder.flush();
    std::hint::black_box(decoder.next_picture().unwrap().planes());
}
RS
)
probe h265-decode kodecs-h265 '"decode"' "$h265_decode"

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

# Decode the checked-in stereo AAC-LC tones as ADTS and HE-AAC v2 as raw access units
# with the explicit AudioSpecificConfig from kodecs-aac/tests/decode.rs.
aac_decode=$(cat <<RS
fn main() {
    use kodecs_aac::{AdtsConfig, AdtsDecoder, Decoder, parse_adts};
    let mut lc = &include_bytes!("$root/kodecs-aac/tests/data/tones.aac")[..];
    let mut adts = AdtsDecoder::new(AdtsConfig::parse(lc).unwrap());
    let mut pcm = [0.0; 4096];
    while !lc.is_empty() {
        let (frame, rest) = lc.split_at(usize::from(parse_adts(lc).unwrap().frame_bytes));
        let samples = adts.decode_interleaved(frame, &mut pcm).unwrap();
        std::hint::black_box((samples, &pcm));
        lc = rest;
    }
    let mut he = &include_bytes!("$root/kodecs-aac/tests/data/he-v2.aac")[..];
    let mut raw = Decoder::new(&[0xeb, 0x09, 0x88]).unwrap();
    while !he.is_empty() {
        let header = parse_adts(he).unwrap();
        let (frame, rest) = he.split_at(usize::from(header.frame_bytes));
        let samples = raw.decode_interleaved(&frame[usize::from(header.header_bytes)..], &mut pcm).unwrap();
        std::hint::black_box((samples, &pcm));
        he = rest;
    }
}
RS
)
probe aac-decode kodecs-aac '' "$aac_decode"

aac_roundtrip=$(cat <<'RS'
fn main() {
    use kodecs_aac::{ChannelLayout, Decoder, Encoder, SampleRate};
    let mut encoder = Encoder::new(SampleRate::Hz48000, ChannelLayout::Mono, 64_000).unwrap();
    let mut decoder = Decoder::new(&encoder.config()).unwrap();
    let mut packet = vec![0; encoder.max_packet_len()];
    let tone: [f32; Encoder::FRAME_LEN] = std::array::from_fn(|i| (i as f32 * 0.1).sin() * 0.5);
    let mut pcm = [0.0; Encoder::FRAME_LEN];
    // The first decoded frame is priming. Flush the tone with silence.
    for frame in [&tone, &[0.0; Encoder::FRAME_LEN]] {
        let bytes = encoder.encode_interleaved(frame, &mut packet).unwrap();
        let samples = decoder.decode_interleaved(&packet[..bytes], &mut pcm).unwrap();
        std::hint::black_box((bytes, samples, &pcm));
    }
}
RS
)
probe aac-decode-encode kodecs-aac '' "$aac_roundtrip"

aec_process=$(cat <<'RS'
fn main() {
    use kodecs_aec::{AudioProcessor, Channels, Config, FrameRate, Stream};
    let stream = Stream::new(FrameRate::Khz48, Channels::Mono);
    let mut processor = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
    let render: [f32; 480] = std::array::from_fn(|i| (i as f32 * 0.1).sin() * 0.2);
    let mut capture: [f32; 480] = std::array::from_fn(|i| render[i] * 0.5 + (i as f32 * 0.03).sin() * 0.3);
    processor.process_render(&[&render]).unwrap();
    let telemetry = processor.process_capture(&mut [&mut capture]).unwrap();
    std::hint::black_box((telemetry, &capture));
}
RS
)
probe aec-process kodecs-aec '' "$aec_process"

# Build and read a deterministic CMAF stream, then index the completed recording. Keeping the
# bytes in the probe forces the mux, demux and indexer through the linker.
mp4_probe=$(cat <<'RS'
fn main() {
    use kodecs_mp4::{FourCC, fmp4::{Brands, Demux, Event, InitTrack, Input, Limits, Mux, Run, RunFlags, TrackKind}, mp4::Index};
    use std::num::{NonZeroU32, NonZeroU64};
    let limits = Limits { metadata: 4096, samples: 8, media: 1024 };
    let mut entry = vec![0; 28];
    entry[7] = 1;
    entry[17] = 1;
    entry[19] = 16;
    entry[24..26].copy_from_slice(&48_000u16.to_be_bytes());
    entry.extend_from_slice(b"\0\0\0\x13dOps\0\x01\0\0\0\0\xbb\x80\0\0\0");
    let track = InitTrack { id: NonZeroU32::MIN, timescale: NonZeroU32::new(48_000).unwrap(), kind: TrackKind::Audio, entry_kind: FourCC::new(*b"Opus"), entry_body: &entry, duration: 960, size: 3, flags: 0, media_start: None };
    let mut init = Vec::new();
    Mux::init(Brands { major: FourCC::new(*b"isom"), minor: 0, compatible: &[FourCC::new(*b"iso6")] }, &[track], |bytes| init.extend_from_slice(bytes)).unwrap();
    let packets = [b"one".as_slice(), b"two", b"tri"];
    let samples = [Input::new(packets[0], 960, 0), Input::new(packets[1], 960, 1), Input::new(packets[2], 960, -1)];
    let flags = [0x0200_0000, 0x0101_0000, 0x0101_0000];
    let mut fragment = Vec::new();
    Mux::new(limits).fragment(Run::new(1, 7, 960, RunFlags::PerSample(&flags)), &samples, |bytes| fragment.extend_from_slice(bytes)).unwrap();
    let mut demux = Demux::with_limits(limits);
    let mut total = 0;
    demux.push(&init, |_| {}).unwrap();
    for chunk in fragment.chunks(5) { demux.push(chunk, |event| if let Event::Data(bytes) = event { total += bytes.len(); }).unwrap(); }
    demux.finish().unwrap();
    let mut file = [init, fragment].concat();
    let index = Index::parse(&file).unwrap();
    std::hint::black_box((&mut file, total, index.tracks[0].samples.len(), NonZeroU64::MIN));
}
RS
)
probe mp4 kodecs-mp4 '' "$mp4_probe"

# Exercise the default WebRTC browser surface. The fixed offer is intentionally small, while the
# packetizer, SRTP and shared-ring calls keep each of their real cores alive in the final binary.
webrtc_probe=$(cat <<'RS'
fn main() {
    use bytes::Bytes;
    use kodecs_webrtc::*;
    use std::{num::{NonZeroU16, NonZeroUsize}, hint::black_box};
    let offer = "v=0\r\no=- 1 2 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\na=group:BUNDLE a\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:a\r\na=ice-ufrag:abcd\r\na=ice-pwd:0123456789012345678901\r\na=fingerprint:sha-256 00:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D:0E:0F:10:11:12:13:14:15:16:17:18:19:1A:1B:1C:1D:1E:1F\r\na=setup:actpass\r\na=rtcp-mux\r\na=rtpmap:111 opus/48000/2\r\n";
    let parsed = parse_offer(offer).unwrap();
    let written = write_offer(&parsed).unwrap();
    let mut stun = [0; 512];
    let binding = Binding { priority: Some(1), role: Some(Role::Controlled(2)), ..Binding::new(Class::Request, [3; 12]) };
    let stun_len = write_stun(&mut stun, binding, b"abcd:efgh", Some(b"0123456789012345678901")).unwrap();
    let message = StunMessage::parse(&stun[..stun_len]).unwrap();
    message.verify(b"0123456789012345678901").unwrap();
    let packetizer = Packetizer::new(Codec::H264, NonZeroU16::new(100).unwrap(), NonZeroUsize::new(100).unwrap());
    let packets = packetizer.packetize(&[&[0x67, 1], &[0x28, 2]], 77, false, false).unwrap();
    let payload = Payload { sequence: 9, timestamp: 77, marker: true, data: &packets[0].payload };
    let nals = depacketize(Codec::H264, &[payload], NonZeroUsize::new(100).unwrap()).unwrap();
    let mut rtcp = [0; 32];
    let rtcp_len = RtcpPacket::Pli { sender: 1, media: 2 }.write(&mut rtcp).unwrap();
    let control = parse_rtcp(&rtcp[..rtcp_len], 1).unwrap();
    let key = SrtpKey::new(SrtpProfile::AeadAes128Gcm, [5; 16], &[6; 12]).unwrap();
    let mut sender = SrtpSender::new(key);
    let key = SrtpKey::new(SrtpProfile::AeadAes128Gcm, [5; 16], &[6; 12]).unwrap();
    let mut receiver = SrtpReceiver::new(key, NonZeroUsize::MIN);
    let mut encrypted = [0; 128];
    let clear_len = RtpPacket::new(Header { marker: false, payload_type: 96, sequence: 1, timestamp: 2, ssrc: 3 }, &nals[0]).write(&mut encrypted).unwrap();
    let encrypted_len = sender.protect_rtp(&mut encrypted, clear_len).unwrap();
    let clear = receiver.unprotect_rtp(&mut encrypted[..encrypted_len]).unwrap();
    let mut ring = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
    let mut viewer = ring.subscribe(Stream { ssrc: 1, payload_type: 96, first_sequence: 100 }, Stream { ssrc: 2, payload_type: 97, first_sequence: 200 }, 5).unwrap();
    ring.push(CodecPacket { payload: Bytes::from_static(b"ring"), marker: true, timestamp: 7 }).unwrap();
    let mut scratch = [0; 128];
    let fanout = viewer.send(&ring, 0, &[], &mut scratch).unwrap().unwrap();
    black_box((written, message.username, control, clear, fanout.header, fanout.payload));
}
RS
)
webrtc_dependency="$(dependency kodecs-webrtc '')
bytes = \"1\""
native+=(webrtc)
add_native webrtc kodecs-webrtc '' "$webrtc_dependency" "$webrtc_probe"

wasm=()
wasm_scalar=()
wasm_simd128=()
add_wasm() {
	local name=$1 dependency=$2 source=$3 group=wasm-scalar
	if [[ $name == *-simd128 ]]; then
		group=wasm-simd128
		wasm_simd128+=("$name")
	else
		wasm_scalar+=("$name")
	fi
	local dir="$work/$group/crates/$name"
	mkdir -p "$dir/src"
	cat >"$dir/Cargo.toml" <<EOF_WASM
[package]
name = "kodecs-size-wasm-$name"
version = "0.0.0"
edition = "2024"
autobins = false
[lib]
crate-type = ["cdylib"]
[dependencies]
$dependency
EOF_WASM
	printf '%s\n' "$source" >"$dir/src/lib.rs"
}

wasm_probe() {
	wasm+=("$1")
	add_wasm "$1" "$(dependency "$2" "$3")" "$4"
}

h264_wasm=$(cat <<RS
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
)
wasm_probe h264-decode kodecs-h264 '"decode"' "$h264_wasm"
wasm_probe h264-decode-simd128 kodecs-h264 '"decode"' "$h264_wasm"

# Decode the first picture from the checked-in HEVC fixture. The slice type is only known at run time,
# so the module holds inter prediction and the loop filters too.
h265_wasm=$(cat <<RS
use kodecs_h265::{Decoder, Units};

#[unsafe(no_mangle)]
pub extern "C" fn kodecs_size_probe() -> usize {
    let bytes = include_bytes!("$root/kodecs-h265/tests/data/main_64x64_bframes_10f.h265");
    let mut units = Units::new(bytes);
    let mut first = Vec::new();
    let mut picture = false;
    while let Some(nalu) = units.next(1 << 26).unwrap() {
        let starts = nalu.is_slice() && nalu.payload().first().is_some_and(|byte| byte & 0x80 != 0);
        if starts && picture { break; }
        first.extend_from_slice(&[0, 0, 0, 1]);
        first.extend_from_slice(nalu.data());
        picture |= starts;
    }
    let mut decoder = Decoder::new();
    let result = decoder.decode_access_unit(&first, 0).ok();
    let mut samples = 0;
    while let Some(picture) = decoder.next_picture() { samples += picture.planes().y.data.len(); }
    usize::from(result.is_some_and(|unit| unit.picture)) + samples
}
RS
)
wasm_probe h265-decode-simd128 kodecs-h265 '"decode"' "$h265_wasm"

# Export a native probe's entry point so the cdylib keeps the same work alive.
main_wasm() {
	wasm_probe "$1-simd128" "$2" '' "$3
#[unsafe(no_mangle)]
pub extern \"C\" fn kodecs_size_probe() { main() }"
}
main_wasm_extra() {
	wasm+=("$1-simd128")
	add_wasm "$1-simd128" "$2" "$3
#[unsafe(no_mangle)]
pub extern \"C\" fn kodecs_size_probe() { main() }"
}
main_wasm opus-decode kodecs-opus "$opus_decode"
main_wasm opus-decode-encode kodecs-opus "$opus_roundtrip"
main_wasm aac-decode kodecs-aac "$aac_decode"
main_wasm aac-decode-encode kodecs-aac "$aac_roundtrip"
main_wasm aec-process kodecs-aec "$aec_process"

# Conversions both ways and both scalers. One layout of each reaches every kernel, as the layout is
# a runtime choice.
yuv_convert=$(cat <<'RS'
fn main() {
    use kodecs_yuv::*;
    let color = Color { matrix: Matrix::Bt709, range: Range::Limited };
    let (from, to) = (Size { width: 64, height: 64 }, Size { width: 48, height: 32 });
    let rgba: Vec<u8> = (0..64 * 64 * 4).map(|i| (i * 7) as u8).collect();
    let (mut y, mut uv) = ([0; 64 * 64], [0; 64 * 32]);
    let nv12 = Nv12 { y: Plane { data: &mut y[..], stride: 64 }, uv: Plane { data: &mut uv[..], stride: 64 } };
    from_rgb(from, Plane { data: &rgba, stride: 256 }, Packed::Rgba, Yuv::Nv12(nv12), color).unwrap();
    let (mut small_y, mut small_uv) = ([0; 48 * 32], [0; 48 * 16]);
    YuvScaler::new(from, to, Filter::CatmullRom).unwrap().scale_nv12(
        Nv12 { y: Plane { data: &y, stride: 64 }, uv: Plane { data: &uv, stride: 64 } },
        Nv12 { y: Plane { data: &mut small_y, stride: 48 }, uv: Plane { data: &mut small_uv, stride: 48 } },
    ).unwrap();
    let small = Nv12 { y: Plane { data: &small_y[..], stride: 48 }, uv: Plane { data: &small_uv[..], stride: 48 } };
    let mut out = [0; 48 * 32 * 4];
    to_rgb(to, Yuv::Nv12(small), Plane { data: &mut out, stride: 192 }, Packed::Rgba, color).unwrap();
    let mut packed = [0; 64 * 64 * 4];
    PackedScaler::new(to, from, Filter::Bilinear).unwrap()
        .scale(Plane { data: &out, stride: 192 }, Plane { data: &mut packed, stride: 256 }, Packed::Rgba).unwrap();
    std::hint::black_box(&packed);
}
RS
)
main_wasm yuv kodecs-yuv "$yuv_convert"
main_wasm mp4 kodecs-mp4 "$mp4_probe"
main_wasm_extra webrtc "$webrtc_dependency" "$webrtc_probe"

build_native_workspace() {
	# Remap each workspace member's directory to match standalone `src/main.rs` panic paths.
	local flags="--remap-path-prefix=$root=." name
	for name in empty "${native[@]}"; do
		flags+=" --remap-path-prefix=crates/$name/="
	done
	# Resolve and write the shared Cargo.lock once before spawning parallel batches so distinct
	# target dirs never race rewriting the lockfile.
	cargo metadata --format-version=1 --manifest-path "$work/native/Cargo.toml" >/dev/null
	# Batch 0 holds every probe with shared dependencies (compiled once). Extra batches only
	# hold conflicting feature sets of zero-dep codecs (h264/h265), so running batches in
	# parallel avoids serializing their wall time without duplicating shared dependencies.
	local i batch_pids=() pid
	for ((i = 0; i < ${#native_batches[@]}; i++)); do
		(
			# shellcheck disable=SC2086
			CARGO_BUILD_JOBS=$workspace_jobs RUSTFLAGS="$flags" \
				cargo build --quiet --locked --release --manifest-path "$work/native/Cargo.toml" \
				--target-dir "$work/target-native-$i" ${native_batches[$i]}
		) &
		batch_pids+=($!)
	done
	for pid in "${batch_pids[@]}"; do wait "$pid"; done
	for ((i = 0; i < ${#native_batches[@]}; i++)); do
		local pkg
		for pkg in ${native_batches[$i]}; do
			[[ $pkg == -p ]] && continue
			name=${pkg#kodecs-size-native-}
			stat -c '%s' "$work/target-native-$i/release/probe-$name" >"$work/rows/native-$name"
		done
	done
}

postprocess_wasm() {
	local group=$1 name=$2 wasm=$3
	local opt="$work/$group/crates/$name/optimized.wasm"
	wasm-opt -Oz --enable-simd --enable-bulk-memory-opt --enable-nontrapping-float-to-int "$wasm" -o "$opt"
	brotli -q 11 -c "$opt" >"$opt.br"
	gzip -9 -n -c "$opt" >"$opt.gz"
	jq -cn --arg name "$name" --argjson raw "$(stat -c %s "$wasm")" --argjson opt "$(stat -c %s "$opt")" \
		--argjson brotli "$(stat -c %s "$opt.br")" --argjson gzip "$(stat -c %s "$opt.gz")" \
		'{name:$name,raw:$raw,opt:$opt,brotli:$brotli,gzip:$gzip}' >"$work/rows/wasm-$name"
}

build_wasm_workspace() {
	local group=$1 flags=$2
	shift 2
	local name
	for name in "$@"; do
		flags+=" --remap-path-prefix=crates/$name/="
	done
	local opt_pids=() pid pkg wasm fd build_pid
	# Postprocess each .wasm artifact as soon as Cargo finishes linking it.
	exec {fd}< <(
		CARGO_BUILD_JOBS=$workspace_jobs RUSTFLAGS="$flags" \
			cargo build --quiet --release --lib --workspace --manifest-path "$work/$group/Cargo.toml" \
			--target wasm32-unknown-unknown --target-dir "$work/target-$group" \
			--message-format=json-render-diagnostics |
			jq --unbuffered -r 'select(.reason == "compiler-artifact" and (.target.crate_types | index("cdylib"))) |
				[(.target.name | gsub("_"; "-")), (.filenames[] | select(endswith(".wasm")))] | @tsv'
	)
	build_pid=$!
	while IFS=$'\t' read -r -u "$fd" pkg wasm; do
		name=${pkg#kodecs-size-wasm-}
		postprocess_wasm "$group" "$name" "$wasm" &
		opt_pids+=($!)
	done
	exec {fd}<&-
	wait "$build_pid"
	for pid in "${opt_pids[@]}"; do wait "$pid"; done
	for name in "$@"; do
		[[ -f "$work/rows/wasm-$name" ]] || { echo "bench-size: missing wasm row for $name" >&2; exit 1; }
	done
}

build_native_workspace &
pids+=($!)
build_wasm_workspace wasm-scalar "--remap-path-prefix=$root=." "${wasm_scalar[@]}" &
pids+=($!)
build_wasm_workspace wasm-simd128 "-C target-feature=+simd128 --remap-path-prefix=$root=." "${wasm_simd128[@]}" &
pids+=($!)
finish

empty_size=$(<"$work/rows/native-empty")
native_rows=$(for name in "${native[@]}"; do
	jq -cn --arg name "$name" --argjson bytes "$(<"$work/rows/native-$name")" --argjson empty "$empty_size" \
		'{name:$name,bytes:$bytes,delta_over_empty:($bytes - $empty)}'
done | jq -s .)
wasm_rows=$(for name in "${wasm[@]}"; do cat "$work/rows/wasm-$name"; done | jq -s .)

if [[ $mode == --check-budgets ]]; then
	jq -n --argjson empty "$empty_size" --argjson native "$native_rows" --argjson probes "$wasm_rows" \
		'{empty_binary_bytes:$empty, rows:$native, wasm:{probes:$probes}}' >"$output"
	# One line per ceiling: the probe, its size, its budget, and whether it passes.
	report=$(jq -r --arg arch "$arch" --slurpfile budgets "$budgets" '
		([.rows[] | {("native/" + .name): .delta_over_empty}]
			+ [.wasm.probes[] | {("wasm/" + .name + "/opt"): .opt, ("wasm/" + .name + "/brotli"): .brotli}] | add) as $sizes
		| $budgets[0] as $b
		| ([$b.native[$arch] | to_entries[] | {("native/" + .key): .value}]
			+ [$b.wasm | to_entries[] | .key as $probe | .value | to_entries[] | {("wasm/" + $probe + "/" + .key): .value}] | add) as $ceilings
		| ($sizes + $ceilings | keys[]) as $key
		| $sizes[$key] as $size | $ceilings[$key] as $ceiling
		| [$key, $size // "unmeasured", $ceiling // "unbudgeted",
			(if ($size | type) == "number" and ($ceiling | type) == "number" and $size <= $ceiling then "ok" else "FAIL" end)]
		| @tsv' "$output")
	while IFS=$'\t' read -r name bytes budget result; do
		printf '%-40s %10s %10s %s\n' "$name" "$bytes" "$budget" "$result"
	done <<<$'probe\tbytes\tbudget\tresult\n'"$report"
	if grep -q 'FAIL$' <<<"$report"; then
		echo "bench-size: sizes and $budgets disagree; shrink the code, or refresh the budget as its comment says" >&2
		exit 1
	fi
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

join() { local IFS=,; printf '%s' "$*"; }
jq -n --argjson empty "$empty_size" --argjson native "$native_rows" \
	--argjson libs "[$(join "${lib_rows[@]}")]" --argjson probes "$wasm_rows" '
	{schema_version:2, empty_binary_bytes:$empty, rows:$native, shared_libraries:$libs,
	 wasm:{probes:$probes}}' >"$output"
