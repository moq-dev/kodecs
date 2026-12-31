# [S] Fix kodecs-mediacodec ImageReader aliasing UB, framing, and queue bugs

## Goal

Fix memory-safety, framing, and state-machine bugs in `kodecs-mediacodec`
before first crates.io publication (`#954`): stop moving `ndk::ImageReader`
after registering listeners (eliminating `Box` aliasing UB), reject odd crop
origins, bound `TimestampQueue`, replace hand-rolled Annex B header checks
with `kodecs-h264`/`kodecs-h265` (fixing AUD ordering and missing H.265 VPS),
merge multi-buffer `FLAG_CODEC_CONFIG`, fix `Decoder::drain` and `Codec::submit`
error/EOS paths, and add Miri + fuzz coverage for `picture.rs` and `state.rs`.

Non-goals: publishing `kodecs-mediacodec 0.1.0` (`#954`) or verifying Android
10–11 (`#956`).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix `kodecs-mediacodec`'s `ImageReader` aliasing UB and state/framing
  bugs in `m1` ahead of first publish (`#954`) and add Miri over `picture.rs`'s
  `MaybeUninit` slicing (rejected: publishing `0.1.0` with known `Box`
  aliasing UB and unbounded `TimestampQueue`).

1. **Fix `ImageReader` listener `Box` aliasing UB (`kodecs-mediacodec/src/android.rs:420-452`)**:
   - `Decoder::new` calls `reader.set_image_listener(...)` and
     `reader.set_buffer_removed_listener(...)` (which in `ndk 0.9` pass
     `&mut *boxed` as C `context` while storing `Box<Listener>` inside
     `ImageReader`), then moves `reader` into `Arc::new(Reader(reader))`.
   - Place `ImageReader` at its final pinned/heap address (e.g. `Arc`/`Box`
     constructed first, or direct pinned/raw listener context pointers)
     *before* registering listeners.
2. **Fix framing, crop, and queue bugs in `picture.rs`, `state.rs`, and `android.rs`**:
   - **Odd crop origins (`picture.rs:175-197, 251-263`)**: fail loud on odd
     `left`/`top` crop origins (matching `kodecs-mediafoundation/src/policy.rs:236`)
     instead of silently shifting 4:2:0 chroma by 1 luma sample.
   - **Bound `TimestampQueue` (`state.rs:108-137`)**: cap `pending` (matching
     `kodecs-mediafoundation`'s 256-entry cap) and prune older entries when a
     later sample matches so hardware encoder frame drops do not leak memory
     linearly or produce stale fallback timestamps.
   - **Use `kodecs-h264`/`kodecs-h265` instead of hand-rolled `opens_with_parameter_set` (`state.rs:201-208`, `android/test.rs:88-96`)**:
     prepend cached parameter sets *after* any leading AUD NAL unit, and for
     H.265 ensure VPS (32), SPS (33), and PPS (34) are all present rather than
     stopping on SPS alone.
   - **Merge multi-buffer `FLAG_CODEC_CONFIG` (`android.rs:254-255`)**:
     merge parameter sets emitted across separate `FLAG_CODEC_CONFIG` buffers
     instead of overwriting `self.parameter_sets = Some(sets)` and dropping
     earlier VPS/SPS.
   - **Fix `Decoder::drain` & `Codec::submit` edge cases (`android.rs:95-107, 307, 572-592`)**:
     set `self.phase = Phase::Ended` only *after* `self.acquire(seen)?`
     succeeds; allow draining a 0-byte EOS marker (`render == false`) even
     when all 8 `OUTPUT_SLOTS` are held; avoid masking the original `fill`
     error in `Codec::submit` and guard `AMediaCodec_getInputBuffer` null;
     validate an upper bound on `config.keyframe_interval` before
     `as_secs_f32()`.
3. **Add Miri gate and fuzz target**:
   - Add `[tests.miri-mediacodec]` in `quest.toml` + `just miri` so the
     portable `picture.rs` (`MaybeUninit`) and `state.rs` tests run under Miri.
   - Add a `kodecs-mediacodec` fuzz target covering `picture.rs` and
     `state.rs` (wired into `.github/fuzz-targets.sh`).
4. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-mediacodec`, and
     `cargo check --lib --target aarch64-linux-android -p kodecs-mediacodec`
     (plus Android device tests if available, noting any device gap in the PR).

## Hosts

- linux - run `just ci`, `just miri kodecs-mediacodec`, and Android target check.

## Related

- [kodecs-mediacodec-trusted-publisher](/quest/m1/kodecs-mediacodec-trusted-publisher.md) - `0.1.0` crates.io publish waits on this quest
- [kodecs#954](https://github.com/moq-dev/kodecs/issues/954) - first publish of `kodecs-mediacodec 0.1.0`
- [ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md) - adds `aarch64-linux-android` cross-check to CI
