# After m1

## Goal

Native Rattle graduation and ports for all six pure-Rust codec and protocol
crates (`kodecs-h265`, `kodecs-h264`, `kodecs-rtmp`, `kodecs-mpegts`,
`kodecs-srt`, and `kodecs-opus`), new native Rattle crates (`kodecs-mp4`,
`kodecs-flv`, `kodecs-aac`, `kodecs-aec`, `kodecs-rtsp`, and the `kodecs-yuv`
SIMD pixel/color spike), pure-Rust feature, performance, API, and demo work
running in parallel with each crate's Rattle port (H.264 encoder speed,
opt-in Main/CABAC encoding, streaming slice headers, and API spike; H.264/H.265
POC and AU-boundary unification; RTMP throughput; SRT zero-copy ring; browser
WASM demo — migrated into Rattle as each port lands), rewriting `kodecs-vaapi` into a thin typed FFI shell over proven Rattle H.265
cores (`kodecs-vaapi-rewrite/`), hardening public crate APIs to make caller
misuse unrepresentable (`anti-misuse-apis/`), adopting advanced Rattle and AnTT
capabilities across our 13 native-Rattle crates (`rattle-advanced-features/` —
zero-alloc/OOM-free `Allows.antt`, `Slot`/`do ... finally`, verified SIMD/SWAR/CRC
scanning and zero-alloc H.265 header parsing, DSP float verification and
bit-exact Opus SIMD, proof-velocity hygiene, and the `snek-v0.3.0` pin bump),
developer experience, and recurring upstream syncs,
which run on their own schedule without waiting for `m1`.
