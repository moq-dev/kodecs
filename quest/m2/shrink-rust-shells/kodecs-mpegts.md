# [M] Shrink kodecs-mpegts Rust shell into proven Rattle cores with Allows.antt and klaw model

## Goal

Move the bulk of `kodecs-mpegts`'s ~8.1k LoC of unproven handwritten Rust
(`clock.rs`, `demux.rs`, `demux/programs.rs`, `descriptor.rs`, `packet.rs`,
`pes.rs`, `psi.rs`, `schedule.rs` pure state logic) into proven native-Rattle
`.rt` modules certified by `kodecs-mpegts/specs/Allows.antt`, shrinking the
Rust shell to thin `bytes::Bytes`, `std::time::Instant`, and `kodecs-h264`/
`kodecs-h265` call glue, and add a `klaw` exhaustive state-machine model
covering demux continuity, PCR clock recovery, and T-STD scheduling.

Non-goals: changing `kodecs-mpegts`'s public API or MPEG-TS wire behavior;
duplicating `kodecs-h264` or `kodecs-h265` NAL parsing inside `kodecs-mpegts`
(keep delegating to those crates).

## Plan

1. **Audit and port pure stateful logic to `.rt`**:
   - Move pure packet/section/PES state transitions, descriptor parsing,
     program-table (`PAT`/`PMT`) state management, PCR/mux-rate clock math,
     TR 101 290 error accounting, and T-STD buffer/slot scheduling arithmetic
     from `kodecs-mpegts/src/{clock,demux,demux/programs,descriptor,packet,pes,psi,schedule}.rs`
     into `#![total]` / `#![never_panics]` `.rt` modules with `.antt` bounds
     and invariant proofs.
   - Keep `bytes::Bytes` zero-copy payload storage, `std::time::Instant`
     adapters, `tracing`, and calls into `kodecs-h264`/`kodecs-h265` in the
     thin `#[forbid(unsafe_code)]` Rust shell.
   - Add `kodecs-mpegts/specs/Allows.antt` (`no_more` on fixed-size packet/
     clock/header kernels, `fallible_allocations` on dynamic section/schedule
     builders), removing `kodecs-mpegts` from `just lint`'s `Allows.antt`
     allowlist once [mechanical-lints-and-semver-gate](/quest/m1/mechanical-lints-and-semver-gate.md)
     lands.
2. **Add `klaw` exhaustive state-machine model**:
   - Add `klaw = "0.8"` dev-dependency to `kodecs-mpegts/Cargo.toml` and write
     bounded `klaw` models verifying continuity-counter chains, PAT/PMT version
     transitions, PCR wrap/discontinuity recovery, and T-STD buffer/slot
     invariants without panics or unbounded buffering.
3. **Verification**:
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-mpegts/mir/`
     records, verify `nix develop --command just ci`, `just rattle-package`,
     all property tests and fuzz replays, and compare `just bench main -- -p kodecs-mpegts`
     and before/after production Rust LoC in PR `## Validation`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just bench`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md)
- [rbsp-and-mpegts-scanning-followup](/quest/m2/rattle-advanced-features/rbsp-and-mpegts-scanning-followup.md) - touches `kodecs-mpegts/src/{video,psi}.rt` (open PR `#851`)
