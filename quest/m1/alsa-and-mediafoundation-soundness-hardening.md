# [S] Harden ALSA transfer bounds/unsafe lints and MediaFoundation session/OOM edges

## Goal

Close the concrete soundness and error-handling gaps found in post-`#1005`
auditing of `#1026` (`kodecs-alsa`) and `#1009`/`#1050`
(`kodecs-mediafoundation`):
1. **`kodecs-alsa`**: bound `snd_pcm_writei` and `snd_pcm_readi` return counts
   against `frames` (`kodecs-alsa/src/pcm.rs:676, 690`) so a buggy ALSA plugin
   cannot return `n > frames` and cause callers (including `src/lib.rs:32`) to
   slice out of bounds or read uninitialized capture frames; enforce
   `#![deny(unsafe_code)]` with scoped `#[expect(unsafe_code)]` and `// SAFETY:`
   comments; verify Rattle layout format constants against `src/alsa.rs` in
   tests; and update root `README.md`'s `kodecs-alsa` row to note Rattle MIR
   proofs.
2. **`kodecs-mediafoundation`**: check `self.ended` before input validation in
   `mf/encode.rs:248-254` and `mf/decode.rs:117-120`, replace unchecked
   `decoder.index * TICK` (`mf/decode.rs:127`) and `self.index + 1`
   (`mf/encode.rs:335`) with checked arithmetic, and use fallible
   `try_reserve_exact` in `Texture::to_nv12` (`mf/d3d11.rs:133`).

Non-goals: changing public API signatures (owned by
[mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md));
or rewriting ALSA/MediaFoundation OS FFI into Rattle (owned by
`quest/m3/hw-rattle-drivers/`).

## Plan

1. **`kodecs-alsa` bounds, `#![deny(unsafe_code)]`, and constant parity**:
   - Validate `n <= frames` after `snd_pcm_writei` (`pcm.rs:676`) and
     `snd_pcm_readi` (`pcm.rs:690`), returning a typed error (e.g. `EIO`) when
     the driver violates the contract, and add mock-driver tests covering both
     `write` and `read` returning `frames + 1`.
   - Add `#![deny(unsafe_code)]` to `kodecs-alsa/src/lib.rs` with scoped
     `#[expect(unsafe_code, reason = "...")]` and `// SAFETY:` comments on FFI
     calls in `pcm.rs`, `ctl.rs`, `poll.rs`, `device_name.rs`, and `loader.rs`.
   - Add a unit test mechanically asserting that `src/main.rt`'s format-range
     constants match `src/alsa.rs`'s ALSA constants.
   - Update `README.md`'s hardware table row for `kodecs-alsa` to include
     `Rattle MIR proofs`.
2. **`kodecs-mediafoundation` error precedence, checked index math, and fallible alloc**:
   - Check `if self.ended { return Err(Error::Ended); }` before input/buffer
     validation in `mf/encode.rs:248-254` and `mf/decode.rs:117-120`.
   - Replace unchecked `decoder.index * TICK` (`mf/decode.rs:127`) and
     `self.index + 1` (`mf/encode.rs:335`) with `checked_mul` / `checked_add`
     returning a typed error.
   - Replace `Vec::with_capacity` in `Texture::to_nv12` (`mf/d3d11.rs:133`)
     with `try_reserve_exact`, matching `Crop::pack`.
3. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-alsa`,
     `just miri kodecs-mediafoundation`, `just test-host kodecs-alsa`,
     `just semver kodecs-alsa kodecs-mediafoundation`, and cross-check
     `kodecs-mediafoundation` for `x86_64-pc-windows-gnu` (plus Windows live
     tests if available, else note the host gap per `AGENTS.md`).

## Hosts

- linux - run `just ci`, `just miri kodecs-alsa`, `just miri kodecs-mediafoundation`, `just test-host kodecs-alsa`, and Windows cross-check.

## Related

- [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md) - API convergence and `#1046` session 0 documentation
- [linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md) - Phase 2 native Rattle ALSA driver
