# [S] Gate FFI crate changes on path-scoped Miri in quest.toml

## Goal

Make `just miri` accept crate names and add Linux-only, path-scoped Miri gate tasks (`kodecs-alsa/`, `kodecs-pipewire/`, `kodecs-vaapi/`, `kodecs-v4l/`, `kodecs-nvenc/`) to `quest.toml` so changes to an FFI crate run Miri automatically in `just ci` and the merge queue while pure-Rust PRs (including `kodecs-h264` and `kodecs-h265`) pay zero Miri time.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Plan FFI-scoped Miri in `quest.toml`'s gate only, and drop the earlier proposed PipeWire RAII guard refactor because `kodecs-pipewire/src/listener.rs` and `teardown.rs` already unify callback refcounting and deferred teardown across all PipeWire objects (rejected: folding `stream/mod.rs`'s stream-specific `calling`/data-loop `owner` checks into `listener.rs`). Let [audit-crate](/quest/m2/audit-crate.md) drive any remaining `kodecs-pipewire` bug fixes.

Background: [audit-instructions](/quest/m2/audit-instructions.md) found 0 of 4 recent FFI PRs ran `just miri`, and [moq-dev/kodecs#307](https://github.com/moq-dev/kodecs/pull/307) needed two review findings to catch a new subprocess test lacking `cfg_attr(miri, ignore)` that would have broken Nightly Miri.

Why path-scoped tasks instead of `workspace = "cargo"`: `kodecs-vaapi` depends on `kodecs-h264`, `kodecs-h265`, and `kodecs-h264-harness` (dev-dep), so a `workspace = "cargo"` task with `exclude_units` would still run uncached `cargo miri` on `kodecs-vaapi` for every `kodecs-h264` or `kodecs-h265` PR (and miss cached passes on `just ci --all` in the merge queue) even though `kodecs-vaapi` uses only safe H.264/H.265 syntax parsing and Nightly Miri already runs all five FFI crates daily.

Implementation:

- Update `justfile`'s `miri` recipe to `[positional-arguments] miri *crates:` so calling `just miri` with no args still runs all 5 FFI crates (preserving Nightly's behavior) and calling `just miri kodecs-pipewire` runs only the named FFI crate(s) with their existing flags (`-Zmiri-disable-isolation`, `kodecs-v4l` offline filters, `kodecs-nvenc` intentional-leak split).
- Add five per-crate path-scoped gate tasks to `quest.toml` (`[tests.miri-alsa]`, `[tests.miri-pipewire]`, `[tests.miri-vaapi]`, `[tests.miri-v4l]`, `[tests.miri-nvenc]`):
  - `tier = "gate"`, `os = ["linux"]`, `paths = ["kodecs-<name>/"]`, `inputs = ["flake.nix", "flake.lock", "nix/", "Cargo.toml", "Cargo.lock"]`, and `run = "just miri kodecs-<name>"`.
  - Keep `devShells.nightly` in `[repo].cache` in `quest.toml` (already present) so the merge queue substitutes it cleanly from `nix.kixel.quest`.
- Verify `quest check`, confirm a `kodecs-h264` / `kodecs-h265` or other pure-Rust edit skips all five Miri tasks (`0s`), confirm an edit inside one FFI crate runs only that crate's Miri task and caches its pass in `quest test --tier gate`, and measure the added merge-queue time on `just ci --all` (noting the timing in PR `## Validation`).

## Hosts

- linux - Miri runs on Linux FFI crates

## Related

- [Read one crate in full, hunting for bugs](/quest/m2/audit-crate.md) - starts on `kodecs-pipewire`
