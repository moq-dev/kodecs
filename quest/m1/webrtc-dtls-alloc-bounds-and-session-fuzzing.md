# [S] Harden kodecs-webrtc DTLS bounds, clock overflow, and stateful session fuzzing

## Goal

Harden `kodecs-webrtc::Session` ahead of first publish: bound and fallibly
allocate the oversized peer-certificate copy in `poll_dtls`, verify (and fix if
reproducible on `dimpl 0.10`) whether crafted unauthenticated DTLS 1.2/1.3
records on a proven ICE tuple can tear down an active session, fix
`Session::instant` rewinding on `Instant` overflow, add stateful fuzz targets
for `Session`/`IceAgent`/`IceMux`, and add `kodecs-webrtc/proofs/Invariants.antt`.

Non-goals: zeroizing ICE credentials (tracked in
[aec-bypass-and-secret-zeroizing](/quest/m2/rattle-advanced-features/aec-bypass-and-secret-zeroizing.md))
or replacing `dimpl`.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Reproduce crafted DTLS 1.2/1.3 record handling against `dimpl 0.10` with
  a concrete test rather than assuming `dimpl` tears down the session (since
  `dimpl` docs state malformed/replayed records are dropped internally), while
  fixing the verified `poll_dtls` infallible `resize` and `Session::instant`
  clock-rewind bug and closing the stateful fuzzing and proof gaps before first
  publish (rejected: patching `handle_dtls` blindly without a `dimpl 0.10`
  repro).

1. **Bound and fallibly allocate `poll_dtls` peer-cert buffer (`kodecs-webrtc/src/session.rs:367-376`)**:
   - Cap `needed` at a sane WebRTC self-signed certificate limit (e.g. 64 KiB)
     and allocate via `try_reserve_exact`, failing DTLS (`DtlsStep::Failed`)
     rather than infallibly calling `large.resize(needed, 0)`.
2. **Test and harden `handle_dtls` against crafted DTLS 1.2/1.3 records (`kodecs-webrtc/src/session.rs:318-352`, `tests/session.rs:396-419`)**:
   - Extend `tests/session.rs` (`drops_garbage`) to inject crafted DTLS
     1.2/1.3 record headers (`0xFE 0xFD` / `0xFE 0xFF`, unauthenticated
     Alert/Handshake fragments) onto a connected session from the proven
     `(local, remote)` tuple.
   - If `dimpl 0.10` surfaces any non-fatal/unauthenticated error that calls
     `self.dtls_failed(error)` on an active session, drop those records per
     RFC 6347 §4.1.2.7 / RFC 9147 §4.5.2 instead of tearing down the session;
     otherwise keep the adversarial regression test locking in `dimpl`'s
     behavior.
3. **Fix `Session::instant` overflow rewind (`kodecs-webrtc/src/session.rs:285-288`)**:
   - `self.epoch.checked_add(elapsed).unwrap_or(self.epoch)` rewinds backwards
     to `self.epoch` on overflow (contradicting its comment *"stops there"*).
     Clamp forward (retaining the last valid `Instant`) instead of rewinding.
4. **Add stateful fuzz targets and `proofs/Invariants.antt`**:
   - Add stateful fuzz targets for `IceAgent`, `IceMux`, and `Session`
     (ICE+DTLS+SRTP demux/input, wired into `.github/fuzz-targets.sh`).
   - Add `kodecs-webrtc/proofs/Invariants.antt` proving SRTP replay-window,
     ICE pair-cap/anti-amplification credit, and `IceMux` slot/free-list
     invariants (currently `kodecs-webrtc/proofs/Lib.antt` is 1 line).
5. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-webrtc/mir/`
     records, plus `nix develop --command just ci`, `just interop`, and
     `just rattle-package kodecs-webrtc`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just interop`, and `just rattle-package`.

## Related

- [aec-bypass-and-secret-zeroizing](/quest/m2/rattle-advanced-features/aec-bypass-and-secret-zeroizing.md) - `m2` ICE password/secret zeroizing
