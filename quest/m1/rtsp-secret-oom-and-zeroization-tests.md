# [S] Harden kodecs-rtsp secret cloning, Session::transmit poisoning, and add failing-allocator tests

## Goal

Close the remaining credential-handling and OOM-atomicity gaps in `kodecs-rtsp`
after `#1015` and `#1049`:
1. **`Secret` / `Credentials` OOM-aborting `#[derive(Clone)]`
   (`kodecs-rtsp/src/auth.rs:9, 40`)**: `Secret(Vec<u8>)` derives `Clone`,
   performing infallible `Vec::clone` (aborting on OOM and bypassing
   `Secret::buffer`'s capacity discipline).
2. **Brittle `bytes.capacity() != len` rejection (`auth.rs:17`, `client.rs:210`)**:
   Rust's `try_reserve_exact` may legally allocate more than `len` on
   allocators returning usable size, turning valid allocations into spurious
   `Error::OutOfMemory`.
3. **Asymmetric error poisoning in `Session::transmit`
   (`kodecs-rtsp/src/client.rs:387-409`)**: `Session::receive` sets
   `self.failed = true` before running `core.receive`, whereas `transmit` does
   not poison `self` on non-OOM protocol errors (e.g. `Error::Limit`).
4. **Zero failing-allocator or zeroization tests**: unlike `kodecs-mp4`,
   `kodecs-mpegts`, and `kodecs-rtmp`, `kodecs-rtsp` has no `GlobalAlloc` OOM
   test binary or mechanical `Secret::drop` zeroization verification.

Non-goals: adding stack-frame secret wiping inside Rattle MIR (file upstream
on `kixel-ai/rattle` if needed, rather than adding Rust workarounds); or using
`Arc::new` (which is infallible on stable Rust and would move the OOM abort
from `clone()` to `Credentials::new()`).

## Plan

1. **Remove infallible `#[derive(Clone)]` from `Secret` / `Credentials` and fix capacity check (`src/auth.rs`, `src/client.rs`)**:
   - Remove `#[derive(Clone)]` from `Secret` and `Credentials` (clean `0.x`
     break marked `!`) and expose a fallible `Credentials::try_clone(&self) ->
     Result<Self, Error>` backed by `Secret::buffer`, so neither
     `Credentials::new` nor cloning can ever abort on OOM.
   - Drop the brittle `bytes.capacity() != len` rejection in `Secret::buffer`
     and `client.rs:210` (keep `try_reserve_exact(len)` and wipe the full
     backing storage `0..self.0.capacity()` on `Drop`, or convert exact `Vec`
     into `Box<[u8]>` without aborting).
2. **Poison `Session` on non-OOM errors in `Session::transmit` (`src/client.rs:387-409`)**:
   - Keep `Error::OutOfMemory` retryable (preserving `phase`/`cseq`/`count`
     atomicity from `#1049`), and set `self.failed = true` on non-OOM protocol
     errors (`Error::Limit`, `Error::State`, etc.) so `transmit` matches
     `receive`.
3. **Add `kodecs-rtsp/tests/out_of_memory.rs` (`GlobalAlloc`)**:
   - Exhaustively inject allocation failures across `Credentials::new`,
     `Session::transmit` (verifying retry succeeds after OOM without advancing
     CSeq or nonce count), and `Session::receive` (verifying fail-closed
     poisoning).
   - Add a deterministic test verifying `Secret::drop` overwrites the backing
     buffer with zeros before deallocation (observable in the custom allocator's
     `dealloc` hook).
4. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-rtsp`,
     `just semver kodecs-rtsp`, and `just rattle-package kodecs-rtsp`.

## Hosts

- linux - run `just ci`, `just miri kodecs-rtsp`, `just semver kodecs-rtsp`, and `just rattle-package kodecs-rtsp`.
