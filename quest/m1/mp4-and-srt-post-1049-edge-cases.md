# [XS] Close kodecs-mp4 finish OOM/budget edges and kodecs-srt Duration::MAX conclude edge

## Goal

Fix two small correctness/test gaps left after `#1015` and `#1049`:
1. **`kodecs-mp4`**: `finish_only_allocates_the_track_list`
   (`kodecs-mp4/tests/fmp4_alloc.rs:356-375`) only tests a movie with 0 skipped
   tracks (`omitted == 0`), leaving `skipped.try_reserve_exact(omitted)`
   (`src/mp4.rs:248`) untested under OOM; and `read_movie`
   (`kodecs-mp4/src/file.rt:165`) double-counts `Vec<Sample>`'s 24-byte header
   (already inside `Timeline` at `index.rt:389`) in metadata budget accounting.
2. **`kodecs-srt`**: `Listener::conclude` (`kodecs-srt/src/listener/mod.rs:514-563`)
   inserts a caller with `arrived = seen = until = END` when called at
   `now == Duration::MAX`, which then panics `assert_bounded()`
   (`listener/mod.rs:794`, `now < since.saturating_add(idle)`) if called before
   `handle_timeout(Duration::MAX)`.

Non-goals: broader MP4 benchmarking/mux changes (owned by
[containers-zero-copy-and-benches](/quest/m2/physics-limits/containers-zero-copy-and-benches.md))
or `kodecs-srt` `Allows.antt` certification (owned by
[srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md)).

## Plan

1. **`kodecs-mp4` (`src/file.rt:165`, `tests/fmp4_alloc.rs:356-375`)**:
   - Remove the double-counted `size_of::<[u64; 3]>()` (24-byte `Vec<Sample>`
     header already counted in `Timeline`) from `read_movie`'s per-track
     charge in `file.rt:165`, keeping `fmp4_alloc.rs`'s budget assertions
     consistent.
   - Add a failing-allocator test in `fmp4_alloc.rs` with both kept AND
     skipped tracks (`omitted > 0`) verifying `Indexer::finish` fails atomically
     on both `tracks.try_reserve_exact` and `skipped.try_reserve_exact`.
2. **`kodecs-srt` (`src/listener/mod.rs:514-563`, `src/listener/test.rs`)**:
   - Handle `now == Duration::MAX` cleanly in `Listener::conclude` (rejecting
     or expiring without inserting a caller whose deadline cannot satisfy
     `assert_bounded()`), and add a unit test calling `conclude` +
     `assert_bounded()` at `Duration::MAX`.
3. **Verification**:
   - Run `just rattle-prove` on Linux for `kodecs-mp4` and commit refreshed
     `kodecs-mp4/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-mp4`,
     `just miri kodecs-srt`, and `just rattle-package kodecs-mp4`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-mp4`, `just miri kodecs-srt`, and `just rattle-package kodecs-mp4`.
