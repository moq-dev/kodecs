# [S] Partially revert kodecs-rtmp #987 to recover send speed and drop round-trip parsing

## Goal

Revert `#987` (`c18f6a76`)'s regressive `outgoing.rt` dual-queue per-slice FFI
hop and `connect_properties` serialize→`Values::decode`→4×-scan→copy round-trip
in `kodecs-rtmp`, keep `#987`'s genuinely valuable `amf0::Writer` (iterative,
OOM-atomic) and `amf0::Values::error` checked slicing, and recover `#987`'s
`-6.5%..-9.4%` `client_send`/`server_send` and `-6.6%` `amf0::properties`
regressions.

Non-goals: reverting `amf0::Writer` or `amf0::Values::error`; reverting `#991`'s
`client::Config` `Debug` redaction; weakening `kodecs-rtmp/specs/Allows.antt`.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Partially revert `#987` (`c18f6a76`)** — keep `amf0::Writer` and
  `amf0::Values::error`, revert `outgoing.rt` and the `connect_properties`
  serialize→reparse round-trip (rejected: full revert of `#987`; keeping
  `outgoing.rt` and trying to optimize across the dual-queue FFI boundary).

1. **Revert `outgoing.rt` dual-queue without regressing OOM atomicity**:
   - Restore Rust's single `VecDeque<Packet>` outgoing queue in `kodecs-rtmp`,
     removing `outgoing.rt` (56-byte `Headers::none` padding, `done` cursor,
     `copy_within` compaction, and per-slice Rattle FFI hops inside
     `outgoing_slices`) and its unused `snek.toml` exports.
   - **Preserve `#987`'s OOM-atomic queue reservation**: call
     `VecDeque::try_reserve(1)` **before** the link writes chunk headers in
     `Io::send`, `Io::answer`, and `queue_reply` (returning `Error::OutOfMemory`
     with header-compression state completely untouched if the deque cannot
     grow, never aborting in `push_back` or advancing `link.media` before
     reserving), and add a failing-allocator OOM regression test covering
     `send`, `answer`, and `queue_reply`.
2. **Eliminate `connect_properties` serialize→reparse→copy round-trip**:
   - In `kodecs-rtmp/src/client/session.rs:60-65` and
     `kodecs-rtmp/src/server/session.rs:150-154` (and `connect.rt:96-119`),
     encode `connect`/`_result` properties directly without allocating
     `vec![properties]`, serializing `HashMap<String, Amf0Value>` into `Vec<u8>`,
     re-parsing via `Values::decode` to deduplicate keys, and re-copying.
   - Keep nesting-depth validation (`> 64` returning
     `Amf0SerializationError::InvalidContainer`) and keep `#991`'s `Debug`
     redaction intact.
   - Avoid `mem::take(&mut self.config.connect_properties)` before fallible
     serialization (or keep state consistent on error).
3. **Verify speed recovery & checks**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-rtmp/mir/`
     records.
   - Record before/after `just bench origin/main` numbers for `kodecs-rtmp`
     (`client_send`, `server_send`) in PR `## Validation`, confirming recovery to
     within ~1% of pre-`#987` (`30610b0a`) speed.
   - Add a benchmark that builds `connect` and `_result` from populated
     `connect_properties`, and record it at `30610b0a`, before, and after. The
     existing `amf0::properties` bench only calls `Values::decode`, so step 2
     cannot move it: if its `-6.6%` still reproduces, find the cause in the
     decoder separately.
   - Run `nix develop --command just ci`, `just interop`, `just semver kodecs-rtmp`,
     and `just rattle-package kodecs-rtmp`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just interop`, `just semver kodecs-rtmp`, and `just rattle-package kodecs-rtmp`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md) - updated shell-shrink criteria after `#987`
- [mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md) - sibling partial revert for `#989`
