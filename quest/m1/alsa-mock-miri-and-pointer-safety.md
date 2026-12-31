# [S] Add kodecs-alsa mock Miri backend, pointer safety fixes, and fuzzing

## Goal

Close `kodecs-alsa`'s near-zero Miri FFI coverage by adding an offline mock
`Symbols` backend exercised under `just miri kodecs-alsa`, mark
`error::from_alloc` `unsafe fn`, null-check C out-pointers on success, and add
a fuzz target for the wrapper.

Non-goals: replacing `libloading`/`dlsym` symbol loading (musl already skips
hidden `@` symbol versions and has no `dlvsym`); changing `kodecs-alsa` public
semver or requiring a system `libasound-dev` header build dependency.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt + review round 1):

- ✅ Give `kodecs-alsa` its own focused `m1` quest for the mock Miri backend,
  `unsafe fn from_alloc`, null out-pointer checks, and fuzzing, dropping the
  unverified `dlvsym`/musl claim (rejected: leaving all FFI paths
  `#[cfg_attr(miri, ignore)]`; changing `dlsym` without a musl reproduction).

1. **Fix `from_alloc` and null-check C out-pointers (`src/error.rs:84`, `src/pcm.rs:26, 178-183, 558, 1192`, `src/ctl.rs:51`)**:
   - Mark `pub(crate) unsafe fn from_alloc(func: &'static str, p: *mut c_char)`
     as `unsafe` with a `# Safety` contract (it dereferences and `libc::free`s
     an arbitrary pointer).
   - Verify non-null out-pointers after `>= 0` returns from `snd_pcm_open`,
     `snd_pcm_{hw_params,sw_params,status,info}_malloc`, and `snd_ctl_open`
     before wrapping and later passing to `snd_*_free`/`close`.
2. **Add an offline mock backend for Miri and a fuzz target**:
   - Currently `tests/null.rs`, `tests/crash.rs`, `tests/linkage.rs`, and
     `src/loader/test.rs` are all `#[cfg_attr(miri, ignore)]`, so
     `just miri kodecs-alsa` executes zero FFI lifecycle, drop, `from_alloc`,
     slice transfer, or `PollFds` paths.
   - Introduce an internal mockable `Symbols` test layer (matching
     `kodecs-vaapi`/`kodecs-nvenc`/`kodecs-v4l`) with Miri-runnable tests for
     open/close, hw/sw params, `from_alloc`, read/write slice transfers,
     `PollFds`, and error/null-pointer teardown.
   - Add a `kodecs-alsa` fuzz target exercising the mock/stateful wrapper
     (wired into `.github/fuzz-targets.sh`).
3. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-alsa`, and
     `just sanitize` (ALSA null PCM under ASan/LSan).

## Hosts

- linux - run `just ci`, `just miri kodecs-alsa`, and `just sanitize`.
