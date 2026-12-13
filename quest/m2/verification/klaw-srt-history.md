# [S] Model-check kodecs-srt listener and connection with klaw::history

## Goal

Exhaustively check bounded event sequences on real production
`MultiplexListener`, `Connect`, and `DuplexConnection` instances in `kodecs-srt`
using `klaw::history` inside `just test` / `just ci`, catching handshake,
SYN-cookie, retirement, and end-to-end connection edge cases without forcing
`HashMap`, `RandomState`, `ArrivalSpeed`, or `SocketStatistics` into
`Clone + Eq + Hash`. Non-goals: proving multi-cycle liveness here (covered by
[klaw-srt-graph](/quest/m2/verification/klaw-srt-graph.md)).

## Plan

Settled (2026-12-11, `/quest-plan`; updated 2026-12-12, `/quest-plan` — `kixel-ai/kla`
renamed to `kixel-ai/klaw` and published `klaw 0.4.1` with `klaw::history`,
clearing the upstream wait):

- ✅ Use bounded `klaw::history` for end-to-end `MultiplexListener`/`Connect` and
  `DuplexConnection` sequences rather than refactoring telemetry and hash-map
  fields into `Clone + Eq + Hash` (rejected: putting all four SRT models on
  graph `Machine`).
- ✅ Run all models in `just test` / `just ci` with `klaw.opt-level = 3` and
  depths tuned to finish in a few seconds total (rejected: Nightly-only
  `#[ignore]` models).

Implementation:

- Ensure `klaw = "0.4.1"` (which ships `klaw::history`) is wired in
  `kodecs-srt/Cargo.toml` `[dev-dependencies]` and `klaw.opt-level = 3` is set
  in root `Cargo.toml` `[profile.dev.package]`.
- **Listener and caller handshake history model (`listener/mod.rs`, `listener/session.rs`, `pending_connection/connect.rs`)**:
  - Replay fresh `MultiplexListener` (with deterministic RNG/cookie key from
    [kodecs-srt-dos-and-correctness](/quest/m1/kodecs-srt-dos-and-correctness.md))
    and 1 to 2 `Connect` callers across bounded sequences (depth 4 to 6) of
    induction/conclusion delivery, loss, duplication, reordering, SYN-cookie
    bucket ticks, caller restart/replacement from the same address, and async
    `AccessControlResponse` (`Accepted`, `Rejected`, `Dropped`).
  - Assert `sessions` and `retired` remain bounded (`assert_bounded`), a late or
    replayed conclusion never reopens a retired session or displaces a newer
    caller, and rejected or dropped callers never reach `Open`.
  - Add `.find(...)` witnesses reaching `Open`, `Rejected`, and same-address
    replacement.
- **End-to-end `DuplexConnection` history model (`connection/mod.rs`)**:
  - Replay a real paired caller/listener `DuplexConnection` across bounded
    sequences of data sends, packet delivery/drop/reorder, coarse timer ticks,
    shutdown, and key refresh responses.
  - Assert send/receive buffer bounds, no panics, and clean teardown invariants,
    confirming each check fails on a temporarily broken variant during
    development.

## Required

- [Fix kodecs-srt DoS and correctness](/quest/m1/kodecs-srt-dos-and-correctness.md) - supplies deterministic RNG injection and listener `retired` bounds
- [Model-check kodecs-srt key rotation, shutdown, and ARQ with klaw](/quest/m2/verification/klaw-srt-graph.md) - wires `klaw` dev-dependency and `klaw.opt-level = 3` for `kodecs-srt`
