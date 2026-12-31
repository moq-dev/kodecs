# Next

## Goal

Fix user-visible and downstream correctness bugs, FFI soundness/UB hazards
(blocking first publish of unpublished hardware backends), peer-reachable DoS
bounds, performance regressions (`#937` H.264 decode slowdown and slides rate
control), CI platform cross-check and Miri/fuzzing blind spots, and bump
`swole` to `v0.5.0` so agents can iterate aggressively without slipping
correctness, soundness, API, or performance regressions onto `main`.
Pure-Rust shell rewrites, OOM-safety hardening, and codec frontiers live in
`m2`.
