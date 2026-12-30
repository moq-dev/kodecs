# [S] Make just demo-test's Opus browser-lab verification deterministic

## Goal

Make `just demo-test`'s Opus browser-lab verification deterministic and immune
to host-load flakes by driving the `opus.js` WASM Worker in lockstep for codec
assertions while keeping `opus-worklet.js`'s 60 ms overload guard intact on the
live page.

Non-goals: raising, bypassing, or weakening `demo/web/opus-worklet.js`'s 60 ms
(`sampleRate * .06`) real-time overload guard on the live interactive page;
gating Nightly `just demo-test` on live real-time `AudioWorklet` / `#mic`
scheduling under host contention; changing `kodecs-opus` codec behavior or the
deployed browser-lab CSP (`default-src 'none' ...`).

## Plan

Decided 2026-12-30 (`/quest-import` triage of `#868`):

- ✅ Drive `demo/web/opus.js` directly in lockstep over a `MessageChannel`
  inside Chromium for `just demo-test`'s Opus codec assertions, add a
  deterministic test proving a stalled worker triggers `opus-worklet.js`'s
  60 ms overload guard and `"Audio worker fell behind"`, and decouple live
  real-time `AudioWorklet` / `#mic` checks from Nightly `just demo-test`
  (rejected: running the live playground over `OfflineAudioContext`, which runs
  `process()` faster than real time without awaiting async Worker replies and
  trips the overload guard; raising or bypassing the 60 ms budget, which masks
  live overload; closing `#868` as low-frequency, which violates root-cause
  flake policy now that `#882` wired `just demo-test` into
  `.github/workflows/nightly.yml:263-283`).

1. **Drive `demo/web/opus.js` in lockstep inside Chromium (`demo/tests/smoke.js`)**:
   - In `demo/tests/smoke.js`, replace the real-time `AudioWorklet` polling
     section (`demo/tests/smoke.js:139-165`, where `wait` at `:32-38` rethrows
     `.title .error` whenever `demo/web/opus-worklet.js:41-49` exceeds
     `inFlight > sampleRate * .06` and `demo/web/app.js:248-249` calls
     `fail("opus", "Audio worker fell behind")`) with a lockstep harness running
     inside the loaded Chromium page under the real deployed CSP
     (`demo/tests/smoke.js:5-19`).
   - Spawn `./opus.js` (`demo/web/opus.js:6-39`), pass `channel.port1` over a
     `MessageChannel`, await `"ready"`, and exchange one frame at a time over
     `channel.port2` (awaiting each reply before posting the next) so there is
     no real-time deadline or `inFlight` backlog.
   - Generate the same 48 kHz voiced-plus-silence synthetic signal as
     `demo/web/opus-worklet.js:24-31` (sharing a pure helper if clean within
     `AudioWorklet` module/CSP rules) so DTX engages on the identical silence
     gap.
   - Preserve every codec assertion against `demo/wasm/src/lib.rs:321-359`
     (`Opus::process`) and `demo/web/opus.js:6-39`:
     - `final_range` lock (`sent > 0 && sent === received`),
     - bitrate switch (`128 kbps`),
     - all 6 valid Opus frame durations (`[120, 240, 480, 960, 1920, 2880]`
       samples, returning to `960`),
     - DTX (`in_dtx === true` during silence),
     - burst PLC (`burst = 3`, `loss = 20` reaching `longest >= 3` and
       `plc === lostFrames * 960`).
   - Keep deterministic UI checks on the Opus tab controls
     (`demo/web/index.html:68-96`, `demo/web/app.js:158-203`: `#bitrate`,
     `#duration`, `[data-audio=raw|decoded]`, `#dtx`, `#loss`, `#burst`,
     `#stop` formatting and state wiring) without depending on live
     `AudioContext` real-time deadlines.
2. **Cover `opus-worklet.js` playback/stats wiring and the 60 ms overload guard deterministically**:
   - Keep `demo/web/opus-worklet.js:15-20,41-49`'s 60 ms overload check and
     `demo/web/app.js:7-11,248-249`'s `"Audio worker fell behind"` error handler
     intact on the live page.
   - Add a deterministic happy-path playback/rendering check covering `listen()`,
     `opus-worklet.js`'s reply queue (`demo/web/opus-worklet.js:50-63`), and
     `plot()` (`demo/web/app.js:185-203`): intercept `**/opus.js` with a
     lightweight instant-reply stub worker (no WASM CPU load, so replies never
     miss the 60 ms budget even on a busy host) or feed `opus-worklet.js` +
     `plot()` deterministic canned replies, asserting `#range-lock`,
     `#opus-mode`, `#opus-packet`, `#monitor` (`raw` / `decoded`), `#opus-dtx`,
     `#opus-plc`, and `#stop` render and transition cleanly.
   - Add a deterministic overload-guard test in `demo/tests/smoke.js` proving a
     stalled worker triggers the guard end-to-end: intercept `**/opus.js` with
     `page.route` (matching the `**/inspect.js` pattern at
     `demo/tests/smoke.js:184-194`) using a stub module that replies `"ready"`
     on `self` and drops incoming `MessageChannel` frames, click `#opus-run`
     (`demo/web/index.html:71`), and assert `#opus-status.error` shows
     `"Audio worker fell behind"` and `#stop` returns to disabled (and/or test
     `opus-worklet.js`'s threshold directly on an `OfflineAudioContext` with a
     non-replying port). Isolate this expected UI error so normal assertions
     still require zero console/page/network errors.
3. **Decouple live real-time `AudioWorklet` / `#mic` checks from Nightly**:
   - Keep live real-time `AudioWorklet` playback and `#mic`
     (`demo/web/index.html:72`) throughput checks out of the deterministic
     Nightly `just demo-test` gate (`just/demo.just:34-36`,
     `.github/workflows/nightly.yml:263-283`). If a manual real-time audio/mic
     smoke check is retained for local verification, expose it as a separate
     non-Nightly recipe (e.g., `just demo-test-live`).
4. **Verification**:
   - Run `nix develop .#demo --command just demo-test` repeatedly on Linux,
     including pinned to one core with `taskset -c 0` (never loading host CPU)
     to confirm immunity to scheduling slowdowns.
   - Temporarily disable `opus-worklet.js`'s overload guard and confirm the
     deterministic overload test fails loudly, then restore it.
   - Run `nix develop --command just ci` on Linux.

## Hosts

- linux - run `nix develop .#demo --command just demo-test` in headless Chromium and `just ci`.

## Closes

- [#868](https://github.com/moq-dev/kodecs/issues/868)

## Related

- [kodecs#895](https://github.com/moq-dev/kodecs/pull/895) - open draft PR (`t3/mockup-kodecs-website`) that also touches `demo/tests/smoke.js`, `demo/web/app.js`, and `just/demo.just`
