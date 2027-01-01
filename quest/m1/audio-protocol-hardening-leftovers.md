# [S] Close audio and protocol hardening leftovers in aec, mp4, rtsp, and srt

## Goal

Close four small, verified hardening leftovers from the `#965`–`#982` blitz
across `kodecs-aec`, `kodecs-mp4`, `kodecs-rtsp`, and `kodecs-srt`: eliminate
the stack-allocated `Canceller::new()` inside `Canceller::reset`, replace
`Indexer::finish`'s non-guaranteed in-place `collect()` with one that needs no
second list, plus failing-allocator OOM tests, eliminate heap-reallocation and
stack-digest secret leaks in `kodecs-rtsp`'s `Credentials::authorization`, and
align `kodecs-srt`'s `Listener::assert_bounded` with its lowered-limit contract.

Non-goals: porting `kodecs-srt`'s shell into Rattle (owned by
[kodecs-srt](/quest/m2/shrink-rust-shells/kodecs-srt.md)); breaking public
semver on any of the four crates.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Bundle these four surgical hardening leftovers into one `[S]` `m1`
  quest** (rejected: 4 separate `[XS]` PRs; deferring secret-hygiene and OOM
  leftovers indefinitely).

1. **`kodecs-aec` (`kodecs-aec/src/echo.rt:103-107, 121-128`; `src/suppress.rt:131-141`)**:
   - Update `Canceller::reset(&mut self)` (added in `#973`) to reset in place
     (zeroing fields + `init()`, or dedicated in-place reset) instead of
     constructing `Canceller::new()` on the stack (`dsp.rs:589` explicitly notes
     `Canceller` is too large for the stack).
   - Add direct bit-exact parity tests asserting `Canceller::new() == zeroed + init()`
     and `Suppressor::new() == zeroed + init()` (or derive `new()` from
     zeroed + `init()`) so future fields cannot silently drift.
2. **`kodecs-mp4` (`kodecs-mp4/src/mp4.rs:375-389, 496-517`)**:
   - Replace `timeline.finish().into_iter().map(...).collect()` in
     `Indexer::finish()` (which relies on non-guaranteed stdlib `SpecFromIterNested`
     in-place specialization and aborts on OOM if it does not fire) with a route
     that never holds two lists, such as the timeline building `Sample`s from the
     start. Do not copy into a second `try_reserve_exact` list: it doubles a long
     recording's peak and refuses files that index today.
   - In `Indexer::track()`, check `limits.metadata` **before** allocating
     `entry` via `try_reserve_exact` so transient peak memory cannot reach
     `2 * limits.metadata`.
   - Add a failing-allocator OOM test in `kodecs-mp4/tests/` covering
     `Indexer::track`, `Indexer::finish`, and `Repair` pending-update OOM
     recovery (matching `kodecs-mpegts/tests/out_of_memory.rs` and
     `kodecs-h264/tests/out_of_memory.rs`).
3. **`kodecs-rtsp` (`kodecs-rtsp/src/auth.rs:55-89`)**:
   - Construct `Zeroizing::new(String::with_capacity(exact_len))` **before**
     formatting `response`, `qop`, `nc`, `cnonce`, and `opaque` so no
     reallocation can leave secret bytes in a freed heap buffer, and wrap
     intermediate `Md5::digest` / `Sha256::digest` stack arrays in `Zeroizing`.
   - Add a unit test verifying `out.capacity()` does not reallocate during
     `Credentials::authorization` across Digest MD5/SHA-256 with `qop`/`opaque`.
4. **`kodecs-srt` (`kodecs-srt/src/listener/mod.rs:722-739`)**:
   - Align `assert_bounded` (`listener/mod.rs:722-739`) with its lowered-limit
     contract (either allow lowered limits cleanly in the assertion as the doc
     comment at line 722 claims, or reject/trim on lowering and update the
     comment + add a regression test calling the limit setters after callers
     have already registered). (Keep `Listener::add`'s tally increment as-is,
     since `address.admits` at `mod.rs:538` and `callers.rt:173-197` already
     guarantees admission without eviction.)
5. **Verification**:
   - Run `just rattle-prove` on Linux for `kodecs-aec` (and any other edited
     `.rt` crate) and commit refreshed `mir/` records.
   - Run `nix develop --command just ci`, `just semver kodecs-aec kodecs-mp4 kodecs-rtsp kodecs-srt`,
     and `just rattle-package kodecs-aec kodecs-mp4 kodecs-rtsp kodecs-srt`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, and `just rattle-package`.
