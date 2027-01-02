# Next

## Goal

Fix user-visible and downstream correctness bugs, performance
regressions (`#937` H.264 decode slowdown and deterministic `swole sim` bench
split), the `swole` `v0.5.0` bump (`#816`), `kodecs-h265` zero-alloc `peek_id`
and `Vui::hrd_parameters` removal, post-`#1005` soundness/OOM/Miri follow-ups
(`alsa`, `mediafoundation`, `videotoolbox`, `vkvideo`, `rtsp`, `aec`, `mp4`,
`srt`, `yuv`), doctest target isolation (`#1052`), cross-pin `just bench`
(`#1031`), and CI cost, tiering, and invariant blind spots.
Longer-horizon Rattle migrations, remaining shell rewrites, hardware video API
convergence, and WASM/quality/perf frontiers live in `m2`; hardware codec
expansions and full Rust-shell/FFI retirements live in `m3`.
