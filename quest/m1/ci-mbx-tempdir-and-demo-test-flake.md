# [S] Fix rattle-package mbx tempdir race and Nightly demo-test Opus deadline flake

## Goal

Eliminate two verified CI and Nightly flakes unrelated to codec correctness:
keep `mbx`'s background cache writes out of `just/rattle.py`'s
`TemporaryDirectory` during `just rattle-package` (`#875`), and remove the
60 ms wall-clock real-time Opus `AudioWorklet` overload flake from
`just demo-test` (`#868`, now running in Nightly via `#882`) while preserving
the live page's overload protection.

Non-goals: weakening `just rattle-package`'s offline-without-`snek` isolation
or silencing cleanup failures with `ignore_cleanup_errors=True`; raising the
live browser lab's 60 ms overload budget to hide CPU stalls; changing codec
behavior or public Rust APIs.

## Plan

Decided 2026-12-30 (agent, `/quest-plan` 24h audit — internal CI reliability):

- ✅ Fix both root causes cleanly in one `[S]` `m1` reliability quest: bypass
  the `mbx` Cargo shim inside `just/rattle.py`'s `verify()` (which already
  clears `RUSTC_WRAPPER=""` to test isolated offline archives) rather than
  ignoring cleanup errors, and drive the Opus playground test path in
  `demo/tests/smoke.js` deterministically without a real-time audio deadline
  while keeping `demo/web/opus-worklet.js`'s live 60 ms overload guard intact
  (rejected: `ignore_cleanup_errors=True` leaving orphaned cache directories;
  inflating the 60 ms worklet deadline).

1. **Fix `just/rattle.py` `mbx` temp-dir cleanup race (`#875`)**:
   - In `just/rattle.py`'s `verify()` (`just/rattle.py:313-366`), identify how
     `mbx` wraps `cargo` on `PATH` (check `mbx`'s bypass env var or resolve the
     real `cargo` binary outside `mbx`'s shim directory / set `MBX_DISABLE` or
     equivalent verified against the installed `mbx` CLI) so `cargo fetch` and
     `cargo test --offline` inside the throwaway archive directory never spawn
     async `mbx` cache writers into `temp / "cache"`.
   - Do not use `ignore_cleanup_errors=True`; verify the `TemporaryDirectory`
     cleans up cleanly with zero leftover files.
   - Add a focused test or verification check exercising `just rattle-package`
     repeatedly (e.g. 5+ runs) with the `mbx` shim active on `PATH`.
2. **Make `just demo-test` Opus playground testing deterministic (`#868`)**:
   - `demo/web/opus-worklet.js:42` posts `{overload: true}` when
     `this.inFlight > sampleRate * 0.06`, and `demo/tests/smoke.js:34` rethrows
     any `.title .error` page error — causing sporadic failures on busy hosts
     (and now in Nightly's `Browser lab` job added by `#882`).
   - Decouple the automated codec-path assertions in `demo/tests/smoke.js`
     (bitrate/bandwidth/frame-size controls, DTX, PLC, packet-loss stats, PCM
     output) from Chromium's wall-clock real-time `AudioWorklet` deadline by
     driving the Opus `Worker` directly from the test (do not render the live
     worklet through `OfflineAudioContext`, which runs faster than real time
     and trips the 60 ms `inFlight` limit even sooner), while keeping
     `demo/web/opus-worklet.js`'s live 60 ms overload guard unchanged for real
     users and keeping a lightweight check that the live tab loads cleanly.
   - Reproduce the pre-fix failure by injecting a synthetic 200 ms Worker stall
     in a throwaway check, confirm the deterministic test no longer flakes
     under a synthetic stall, and verify `just demo-test` passes cleanly.
3. **Verification**:
   - Run `nix develop --command just ci` (note `just/rattle.py` is in
     `quest.toml` or affects `rattle-package`), `just rattle-package` on an
     `mbx`-enabled Linux host, and `nix develop .#demo --command just demo-test`.

## Hosts

- linux - run `just rattle-package` with `mbx` on `PATH`, `just demo-test`, and `just ci`.

## Closes

- [#875](https://github.com/moq-dev/kodecs/issues/875)
- [#868](https://github.com/moq-dev/kodecs/issues/868)
