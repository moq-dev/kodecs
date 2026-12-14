# [XS] Make kodecs-pipewire's fd-limit test pass under LeakSanitizer

## Goal

`kodecs-pipewire`'s `channel::test::creation_fails_with_errno_at_fd_limit` passes under `just sanitize` (ASan + LSan) as well as `just ci`, restoring Nightly's `Sanitizers` job without dropping error-path coverage.

## Plan

Found in [moq-dev/kodecs#333](https://github.com/moq-dev/kodecs/pull/333) while checking Nightly run [49173919434](https://github.com/moq-dev/kodecs/actions/runs/49173919434). Culprit: [moq-dev/kodecs#307](https://github.com/moq-dev/kodecs/pull/307) (`d86065e`) added a child-process test that lowers both `rlim_cur` and `rlim_max` of `RLIMIT_NOFILE` to `0`. When the child exits under `just sanitize`, LeakSanitizer tries to open `/proc/<pid>/task` and aborts with `Can't open /proc/.../task for reading`.

- In `kodecs-pipewire/src/channel/test.rs`, read the current `RLIMIT_NOFILE` with `libc::getrlimit`, lower only `rlim_cur` to `0` (preserving `rlim_max`), run the `channel::<u8>()` `EMFILE` assertion, and restore the saved `rlim_cur` before returning so LeakSanitizer can open `/proc/<pid>/task` at exit and still check the `EMFILE` path for leaks.
- Verify the test passes under ASan + LSan (via `just sanitize` on a host with `vivid`, or the `kodecs-pipewire` sanitize command in `justfile`) and `nix develop --command just ci`.
