# [M] Speed up Miri 6.5x and gate FFI crate changes on path-scoped Miri in quest.toml

## Goal

Cut Nightly `just miri` runtime from ~12 min to ~1.5–2 min (~6.5x faster, cutting `kodecs-vaapi` from ~7.8 min to ~30 s and `kodecs-pipewire` from ~2.5 min to ~20 s) and add Linux-only, path-scoped Miri gate tasks (`kodecs-alsa/`, `kodecs-pipewire/`, `kodecs-vaapi/`, `kodecs-v4l/`, `kodecs-nvenc/`) to `quest.toml` so FFI PRs run fast Miri checks automatically in `just ci` and the merge queue while pure-Rust PRs pay zero Miri time.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit & CI speedup interview):

- ✅ Plan FFI-scoped Miri in `quest.toml`'s gate only, and drop the earlier proposed PipeWire RAII guard refactor because `kodecs-pipewire/src/listener.rs` and `teardown.rs` already unify callback refcounting and deferred teardown across all PipeWire objects (rejected: folding `stream/mod.rs`'s stream-specific `calling`/data-loop `owner` checks into `listener.rs`). Let [audit-crate](/quest/m2/audit-crate.md) drive any remaining `kodecs-pipewire` bug fixes.
- ✅ Minimize the unminimized 132 KB `vaapi_h265` regression input, parallelize the 5 FFI crates in `just miri`, and trim `#[cfg(miri)]` seed/offset subsets in `kodecs-vaapi` and `kodecs-pipewire` (preserving 100% of unsafe FFI paths/modes under Miri and keeping native `just test` untouched) so enabling FFI Miri gates does not add ~8 min merge-queue stalls (rejected: lossless-only Miri optimization leaving ~5–6 min runtime).

Background: the 2026-12-24 transcript audit found 0 of 4 recent FFI PRs ran `just miri`, and [moq-dev/kodecs#307](https://github.com/moq-dev/kodecs/pull/307) needed two review findings to catch a new subprocess test lacking `cfg_attr(miri, ignore)` that would have broken Nightly Miri. Meanwhile Nightly run `51606926129` showed `Miri` taking **760 s** (p50 688 s), with **486.6 s (71.5%)** spent in 3 tests: `kodecs-vaapi::fuzz::test::seeds_decode_every_picture` (233.6 s, 9 streams × 4 modes = 280 frames), `kodecs-pipewire::fuzz::test::seeds_are_accepted` (137.8 s, replaying the concatenated stream across all 8 offsets `0..8`), and `kodecs-vaapi::fuzz::test::regressions` (115.2 s, replaying the unminimized 132 KB `vaapi_h265/failing-units-queue-surfaces` file).

Why path-scoped tasks instead of `workspace = "cargo"`: `kodecs-vaapi` depends on `kodecs-h264`, `kodecs-h265`, and `kodecs-h264-harness` (dev-dep), so a `workspace = "cargo"` task with `exclude_units` would still run uncached `cargo miri` on `kodecs-vaapi` for every `kodecs-h264` or `kodecs-h265` PR (and miss cached passes on `just ci --all`) even though `kodecs-vaapi` uses only safe H.264/H.265 syntax parsing and Nightly Miri already runs all five FFI crates daily.

Implementation:

1. **Speed up the 3 slow Miri tests without losing unsafe FFI path coverage**:
   - Minimize `kodecs-vaapi/fuzz/regressions/vaapi_h265/failing-units-queue-surfaces` (currently 132 KB) using `cargo fuzz tmin` (confirming it still exercises the same queue-surfaces path and fails if the fix is reverted).
   - In `kodecs-vaapi/src/fuzz.rs` / `kodecs-vaapi/src/fuzz/test.rs`: under `#[cfg(miri)]`, run `seeds_decode_every_picture` on one representative H.264 stream and one representative H.265 stream across all 4 `MODES` (`0x01`, `0x04`, `0x2a`, `0x1d` — exercising `Whole`/`Pictures`/`Units` and `Derive`/`Copy`/`Export`/`ExportDownload` with held frames), while native `just test` continues decoding all 9 streams.
   - In `kodecs-pipewire/src/fuzz.rs` / `kodecs-pipewire/src/fuzz/test.rs`: under `#[cfg(miri)]`, test offsets `[0, 1, 4]` on the concatenated stream in `seeds_are_accepted` instead of all `0..8` (still exercising aligned, odd-byte misaligned, and 4-byte misaligned reads), while native `just test` continues running all 8 offsets.
2. **Parallel, crate-selectable `just miri`**:
   - Update `justfile`'s `miri` recipe to `[positional-arguments] miri *crates:` so calling `just miri` with no args runs all 5 FFI crates in parallel inside a single `nix develop .#nightly` invocation (or directly when `cargo-miri` is already on `PATH` inside `dev_shell = "nightly"`), collecting every crate's exit status, and calling `just miri kodecs-pipewire` runs only the named FFI crate(s) with their existing flags (`-Zmiri-disable-isolation`, `kodecs-v4l` offline filters, `kodecs-nvenc` intentional-leak split).
3. **Add path-scoped Miri gate tasks to `quest.toml`**:
   - Add five per-crate path-scoped gate tasks (`[tests.miri-alsa]`, `[tests.miri-pipewire]`, `[tests.miri-vaapi]`, `[tests.miri-v4l]`, `[tests.miri-nvenc]`):
     - `tier = "gate"`, `os = ["linux"]`, `dev_shell = "nightly"`, `paths = ["kodecs-<name>/"]`, `inputs = ["Cargo.toml", "Cargo.lock"]`, and `run = "just miri kodecs-<name>"`. (Using `dev_shell = "nightly"` hashes the nightly shell derivation automatically without needing broad `flake.nix`/`flake.lock`/`nix/` inputs.)
   - Keep `devShells.nightly` in `[repo].cache` in `quest.toml` (already present) so the merge queue substitutes it cleanly from `nix.kixel.quest`.
4. **Validation**:
   - Run `quest check`, time `just miri` before/after via `quest gate` (confirming `vaapi` and `pipewire` drop from minutes to tens of seconds), confirm a `kodecs-h264` / `kodecs-h265` edit skips all five Miri tasks (`0 s`), confirm an edit inside one FFI crate runs only that crate's Miri task and caches its pass in `quest test --tier gate`, and verify `nix develop --command just ci`.

## Hosts

- linux - Miri runs on Linux FFI crates

## Related

- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - if landed first, edit `miri` in `just/nightly.just` and preserve its `kodecs-nvenc` leaky-test naming filter
- [Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) - adds intentional-leak `kodecs-nvenc` Miri tests
- [Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell](/quest/m1/verus-direct-invocation.md) - also edits `justfile` and `quest.toml`
- [Read one crate in full, hunting for bugs](/quest/m2/audit-crate.md) - starts on `kodecs-pipewire`
