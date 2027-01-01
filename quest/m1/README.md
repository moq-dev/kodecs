# Next

## Goal

Fix user-visible and downstream correctness bugs (`#1004` H.264 live
rate-control cold-start IDR burst and frequent-IDR overshoot), performance
regressions (`#937` H.264 decode slowdown and deterministic `swole sim` bench
split), fail-closed MIR and materialized-Rust freshness (`#879`), the `swole`
`v0.5.0` bump (`#816`), `kodecs-h264/src/lib.rt` (`#998`), the
2027-01-01 audit's partial reverts (`kodecs-mpegts`, `kodecs-rtmp`), soundness
and bounds fixes (`kodecs-mediafoundation`, `kodecs-vkvideo`,
`kodecs-mediacodec`, H.264/H.265 parser state), CI cost and blind spots, and
then the `0.1.0` crates.io publishes of `kodecs-mediacodec` and
`kodecs-webrtc`.
Longer-horizon Rattle migrations, remaining shell rewrites, WASM/quality
frontiers, and hardware `0.1.0` publishes live in `m2`; hardware codec
expansions live in `m3`.
