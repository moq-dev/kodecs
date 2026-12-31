# Next

## Goal

Fix user-visible and downstream correctness bugs, performance regressions
(`#937` H.264 decode slowdown and slides rate control), and hardware quirks
(`#936` low-bitrate Intel H.265 in `kodecs-mediafoundation`), close mechanical
gate blind spots (`#941` transitive Rattle dependents in `quest.toml`),
decouple `site/check.py` from the fast merge-queue linter, and bump `swole` to
`v0.5.0` so agents can iterate aggressively without slipping correctness, API,
or performance regressions onto `main`.
Pure-Rust rewrites, OOM-safety hardening, and codec frontiers live in `m2`.
