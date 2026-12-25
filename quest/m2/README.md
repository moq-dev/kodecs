# After m1

## Goal

Native Rattle graduation and ports for all six pure-Rust codec and protocol
crates (`kodecs-h265`, `kodecs-h264`, `kodecs-rtmp`, `kodecs-mpegts`,
`kodecs-srt`, and `kodecs-opus`), new native Rattle sans-IO container
extractions from `moq-dev/moq` (`kodecs-mp4` and `kodecs-flv`), pure-Rust big
features and rewrites gated behind their crate's Rattle port (H.264 encoder
speed, streaming slice headers, and API spike; RTMP throughput; SRT zero-copy
ring; browser WASM demo), Linux FFI async hardware pipelines for NVENC and
VA-API, `klaw 0.7` model migration, dependency trimming, developer experience
(docs, examples, benchmarks, `llms.txt`, and `wasm32` compile gate), and
recurring audits and upstream syncs, which run on their own schedules without
waiting for `m1`.
