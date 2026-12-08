# [XS] Fix kodecs-alsa error overflow, poll flag truncation, and loader path

## Goal

Fix `kodecs-alsa`'s error-code negation overflow/truncation and silent poll-flag
truncation, and define explicit `libasound` path loading (either handle-scoped
or before the first probe with isolated test state) so tests and NixOS callers
have predictable loader behavior.

## Plan

Implementation:

- Fix `acheck!` and `Error::from_code` (`kodecs-alsa/src/error.rs`) so
  `i32::MIN` / `c_long::MIN` cannot panic on negation and 64-bit
  `snd_pcm_sframes_t` error values are not silently truncated before checking.
- Use `poll::Flags::from_bits_retain` instead of `from_bits_truncate` in
  `kodecs-alsa/src/pcm.rs` so unknown `POLL*` bits returned by
  `snd_pcm_poll_descriptors_revents` are not silently dropped.
- Define explicit library path selection cleanly in `kodecs-alsa/src/loader.rs`:
  since the process-wide `OnceLock` caches the first load (including a failed
  default soname lookup), either scope explicit path loading to handles that
  use it, or document first-use-only `load_from(path)` selection that rejects
  conflicting later paths and isolates loader state in `pcm::tests` so
  `KODECS_LIBASOUND` is never sensitive to test execution order.
- Add unit tests for `MIN` error codes, poll flag retention, and loader errors
  (exercised in `just ci`).

## Hosts

- linux - ALSA is Linux-only
