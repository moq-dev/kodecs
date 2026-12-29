# [S] Prove replay of validated AMF0 and FLV cursors

## Goal

Remove the three validated AMF0 iterator and lookup panics in `kodecs-rtmp`
and the validated track iterator panic in `kodecs-flv`. Preserve the public Rust
API, including lifetime covariance, and validate whole messages before yielding
borrowed values. Keep decoding allocation-free.

## Plan

Decided 2026-12-29 (afk, /quest-afk): retain the replay checks until the
parser proof and lifetime requirements below are met. The cursor and slice
bounds from [#824](https://github.com/moq-dev/kodecs/pull/824) establish
progress and safe slicing. They do not establish that reparsing a prefix of
an immutable, previously accepted message succeeds. Rattle's `by_decoding`
establishes facts for every memory model of a type.

Prove validation establishes a cursor invariant that each read preserves,
including after restricting a nested container to its own bytes and resetting
the depth. Carry validated AMF0 cursors through `mir2rs` without exposing a
constructor for arbitrary bytes and counts. Check AMF0 benchmarks and Rust
lifetime shortening before replacing the Rust wrappers. Never turn a failed
reparse into an end of iteration.

## Waiting

- kixel-ai/rattle: verify a proof of parser replay for immutable cursors is available as described in [#100](https://github.com/kixel-ai/rattle/issues/100).
- kixel-ai/snek: verify generated opaque read-only cursors support lifetime shortening as described in [#682](https://github.com/kixel-ai/snek/issues/682).

## Hosts

- linux - refresh MIR and check offline packages.
