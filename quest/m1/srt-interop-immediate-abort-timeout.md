# [S] Diagnose and fix SRT interop timeout after immediate abort

## Goal

Instrument `kodecs-srt/tests/interop.rs`'s `Peer::wait` and
`a_libsrt_caller_reports_an_accepted_connection_aborted_at_once` to capture full
failure diagnostics (cipher, command/args, refusal datagram transmission, peer
stdout/stderr, and exit state) on timeout, reproduce and isolate why
`srt-live-transmit` can outlast its 3 s `conntimeo` after an immediate abort,
and fix the root cause without retries or relaxing the 30 s deadline or
`ERROR:CLOSE` assertion.

Non-goals: adding retries, extending the 30 s `TIMEOUT`
(`kodecs-srt/tests/interop.rs:320-337`), weakening the `Reason::Aborted` or
`ERROR:CLOSE` assertions, or building speculative mock-peer machinery
duplicating existing in-process coverage in
`kodecs-srt/src/listener/test.rs:198-246`.

## Plan

1. **Preserve the immediate-abort contract**:
   - Keep the existing contract intact: local `drive()` returns
     `Reason::Aborted`, `srt-live-transmit` exits promptly and logs
     `ERROR:CLOSE`, with no retries and no extending the 30 s `TIMEOUT`
     (`kodecs-srt/tests/interop.rs:320-337`).
2. **Instrument `Peer` and immediate-abort diagnostics**:
   - Upgrade `Peer` (`kodecs-srt/tests/interop.rs:226-345`) to record its
     spawned program and arguments and accept a failure context string in `wait`
     (or `wait_for(case)`), draining `self.log()` (stderr), `self.stdout`, and
     child exit status into the panic message *before* `Drop` kills the child on
     timeout — benefiting all 13 SRT interop tests.
   - In `a_libsrt_caller_reports_an_accepted_connection_aborted_at_once`
     (`kodecs-srt/tests/interop.rs:747-766`), pass `{cipher:?}` into the
     diagnostic context and record/verify that `drive()`
     (`kodecs-srt/tests/interop.rs:456-501`, transmit/event loop at `472-483`)
     actually transmitted the `Rejection(Close)` datagram (timestamps, datagram
     count/type, and any post-abort datagrams).
3. **Reproduce, isolate, and fix the root cause**:
   - Run repeated serialized iterations on Linux x86-64 via:
     `nix develop .#interop --command cargo test -p kodecs-srt --features kodecs-srt/fuzz --test interop a_libsrt_caller_reports_an_accepted_connection_aborted_at_once -- --ignored --test-threads=1`
     (never load host CPU to reproduce a flake).
   - Check the candidate lifecycle and protocol boundaries to distinguish
     whether the refusal datagram was missed, received without closing, or hung
     during `srt-live-transmit` teardown:
     - `socket` remaining bound and unread during `peer.wait()`
       (`kodecs-srt/tests/interop.rs:756-760`),
     - `close_stdin()` / `file://con` EOF ordering vs `ERROR:CLOSE`
       (`kodecs-srt/tests/interop.rs:320-321,755`),
     - retransmitted Conclusion handshakes while the UDP port stays open, and
     - the SRT refusal path in `kodecs-srt/src/connection/mod.rs:456-469`,
       `kodecs-srt/src/connection/engine/mod.rs:461-472`,
       `kodecs-srt/src/connection/engine/status.rs:93-95`,
       `kodecs-srt/src/protocol/handshake/mod.rs:16-36`, and
       `kodecs-srt/src/turn.rt:108-125`.
   - Fix the isolated root cause in `kodecs-srt` or the interop test's
     peer/socket lifecycle. Existing deterministic in-process coverage lives in
     `kodecs-srt/src/listener/test.rs:198-246`
     (`a_connection_aborted_at_once_refuses_its_caller`) — do not build
     speculative mock-peer machinery.
4. **Verification**:
   - Run `nix develop --command just interop` (which invokes `nix develop .#interop`
     per `just/hw.just:22-23`), repeated runs of
     `a_libsrt_caller_reports_an_accepted_connection_aborted_at_once`, and
     `nix develop --command just ci`.

## Hosts

- linux - run `nix develop .#interop` with `pkgs.srt` (`srt-live-transmit`) to reproduce and verify SRT interop.

## Closes

- [#829](https://github.com/moq-dev/kodecs/issues/829)
