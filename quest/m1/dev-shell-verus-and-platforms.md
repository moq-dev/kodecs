# [M] Fix macOS git, vaapi feature leak, Verus caching/args, aarch64 sanitize, and Windows compile check

## Goal

Eliminate recurring cross-host cold-start and platform stalls: ship `pkgs.git` in `dev-shell` so macOS agents can run `git` and `quest` without unsetting `DEVELOPER_DIR` ([moq-dev/kodecs#466](https://github.com/moq-dev/kodecs/issues/466)), disable default features on `kodecs-vaapi`'s and `kodecs-mpegts`'s `kodecs-h264` dependencies ([moq-dev/kodecs#467](https://github.com/moq-dev/kodecs/issues/467)), let `just verify` accept Verus arguments and reuse a per-Verus-version shared target cache across fresh worktrees, fix or clearly diagnose `just sanitize` on aarch64 Linux ([moq-dev/kodecs#496](https://github.com/moq-dev/kodecs/issues/496)), and catch Windows compile/rustdoc breaks locally via a fast `x86_64-pc-windows-gnu` check.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Include all five platform/DX fixes together: `pkgs.git` in `dev-shell` (`#466`), `default-features = false` on `kodecs-vaapi`'s `kodecs-h264` dep (`#467`), `just verify *args` + per-Verus-version shared target dir under `~/.cache/kodecs/verus` (behind `quest gate`), aarch64 `just sanitize` (`#496`), and an `x86_64-pc-windows-gnu` compile check in `flake.nix`'s `dev-shell` (rejected: per-worktree `target/verus` only; skipping the Windows cross-check or `#496`).

Implementation:

1. **macOS `git` in `dev-shell` (`#466`)**:
   - Add `pkgs.git` to `dev-shell`'s `packages` in `flake.nix` so `nix develop` / direnv never hits Apple's `/usr/bin/git` shim under Nix's `DEVELOPER_DIR`.
2. **`kodecs-vaapi` and `kodecs-mpegts` feature hygiene (`#467`)**:
   - Set `default-features = false` on `kodecs-h264` in both `kodecs-vaapi/Cargo.toml` and `kodecs-mpegts/Cargo.toml:23` (matching `kodecs-h265`), and verify `cargo check -p kodecs-vaapi` and `cargo check -p kodecs-mpegts` build without enabling `kodecs-h264/decode` or `kodecs-h264/encode` (confirming `kodecs-h264-harness` remains dev-only).
3. **`just verify *args` and shared Verus target cache**:
   - `cargo-verus` overrides `RUSTC_WRAPPER` internally (so `mbx` cannot cache `vstd` verification). Update `justfile`'s `verify` recipe to `[positional-arguments] verify *args:` forwarding `"$@"` to `cargo verus verify` (documenting `-- --verify-module ...` and `focus` usage in the recipe comment for fast inner loops).
   - Default `verify`'s `--target-dir` (when `CARGO_TARGET_DIR` is unset and outside CI) to a shared per-Verus-version directory under `${XDG_CACHE_HOME:-$HOME/.cache}/kodecs/verus/<verus-version>` keyed on the pinned Verus release in `nix/verus.nix` (and arch), avoiding the 56 s cold `vstd` build+verify in every new worktree while keeping Cargo's built-in target-dir lock safe under `quest gate`. Because `kodecs-h264/verify/lib.rs` pulls sources via `#[path = "../src/..."]`, run `cargo clean -p kodecs-h264-verify` on the shared target dir (keeping `vstd` and proc-macros compiled and verified) before every `cargo verus verify` so Cargo never reuses another worktree's fingerprint and records a false pass in `task_cache = "public"`. Verify `quest.toml`'s `[tests.verify]` task stays deterministic and cacheable, and test with two worktrees holding different `kodecs-h264/src/` edits (confirming a broken proof in worktree A always fails even immediately after worktree B passed).
4. **aarch64 Linux `just sanitize` (`#496`)**:
   - Reproduce the startup `SIGSEGV` on `azure-arm` (`nix develop --command just sanitize` on `kodecs-alsa`/`kodecs-pipewire` vs a trivial `-Zsanitizer=address` binary), isolate whether `-Zbuild-std`, `PIPEWIRE_DLCLOSE`, ASLR/VA-bits (48-bit vs 52-bit on kernel 6.18), or linking causes it, and fix the recipe so aarch64 Linux runs cleanly (or if an upstream kernel/LLVM bug blocks execution on 52-bit VA, fail with an explicit diagnostic and file/link the upstream bug).
5. **Fast Windows cross-target compile check**:
   - Add `targets = [ "x86_64-pc-windows-gnu" ]` to `rust-toolchain` inside `flake.nix` (without changing `rust-toolchain.toml` or Windows MSVC builds) and add a `cargo check --target x86_64-pc-windows-gnu --lib --tests --all-features --locked` step (scoped to changed crates via `just clippy $QUEST_UNITS`, skipping Linux-only C-linking crates if needed — verify `kodecs-alsa`, `kodecs-nvenc`, `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi` all check cleanly as empty/Windows-gated targets, catching regressions like [moq-dev/kodecs#498](https://github.com/moq-dev/kodecs/pull/498) and [moq-dev/kodecs#380](https://github.com/moq-dev/kodecs/pull/380)).
   - Check `nix-cache.yml` / `quest.toml` so the updated `devShells.default` publishes cleanly to `nix.kixel.quest`.
6. **Validation**:
   - Run `nix develop --command just ci`, `just verify -- --verify-module decode::mc`, verify cold worktree `just verify` reuses `vstd`, verify `just sanitize` on both x86_64 and aarch64 Linux, and verify `nix develop --command git --version` on `mini` if reachable (otherwise note macOS check in PR validation).

## Hosts

- linux - verify Verus cache, aarch64 `just sanitize`, and `x86_64-pc-windows-gnu` cross-check

## Closes

- [#466](https://github.com/moq-dev/kodecs/issues/466)
- [#467](https://github.com/moq-dev/kodecs/issues/467)
- [#496](https://github.com/moq-dev/kodecs/issues/496)
