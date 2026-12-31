# [S] Shrink kodecs-flv Rust shell into Rattle and add Invariants.antt and klaw models

## Goal

Move `kodecs-flv/src/shell.rs`'s remaining protocol dispatch (`validate_script_argument`,
`TrackList::parse`, `parse_tracks`/`encode_tracks`, `AudioMessage`/`VideoMessage`
routing) into `kodecs-flv`'s zero-alloc native Rattle core, add
`kodecs-flv/proofs/Invariants.antt` proving script nesting depth/termination
and `write_track` round-trip bounds, and add `klaw` state/round-trip models.

Non-goals: removing the validated track-iterator replay panic before upstream
parser replay lands (owned by
[proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md));
weakening `kodecs-flv/specs/Allows.antt` (`("", no_more)`); breaking
`kodecs-flv` public semver.

## Plan

1. **Port remaining `shell.rs` logic into `kodecs-flv/src/*.rt`**:
   - Move `validate_script_argument` (`shell.rs:176-184`), `TrackList::parse`
     (`shell.rs:399-410`), `parse_tracks`/`encode_tracks` (`shell.rs:497-557`),
     and `AudioMessage`/`VideoMessage` dispatch into `.rt` while preserving
     `("", no_more)` in `kodecs-flv/specs/Allows.antt`.
2. **Strengthen proofs and add `klaw` models**:
   - Add `kodecs-flv/proofs/Invariants.antt` covering `check_argument`
     depth/termination and `write_track` length/round-trip invariants (beyond
     the 7-line `Lib.antt`).
   - Add `klaw` property/model tests exercising Enhanced RTMP multi-track audio/
     video and script-tag round-trips.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-flv/mir/`
     records, plus `nix develop --command just ci`, `just semver kodecs-flv`,
     and `just rattle-package kodecs-flv`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, and `just rattle-package`.

## Related

- [proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md) - validated FLV track cursor replay
- [ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md) - adds `kodecs-flv/tests/fuzz.rs` regression replay
