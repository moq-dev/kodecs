# [M] Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check

## Goal

Eliminate recurring cross-host cold-start and platform stalls: ship `pkgs.git` in `dev-shell` so macOS agents can run `git` and `quest` without unsetting `DEVELOPER_DIR` ([moq-dev/kodecs#466](https://github.com/moq-dev/kodecs/issues/466)), disable default features on `kodecs-vaapi`'s and `kodecs-mpegts`'s `kodecs-h264` dependencies ([moq-dev/kodecs#467](https://github.com/moq-dev/kodecs/issues/467)), fix or clearly diagnose `just sanitize` on aarch64 Linux ([moq-dev/kodecs#496](https://github.com/moq-dev/kodecs/issues/496)), and catch Windows compile/rustdoc breaks locally via a fast `x86_64-pc-windows-gnu` check.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Include the four platform/DX fixes together: `pkgs.git` in `dev-shell` (`#466`), `default-features = false` on `kodecs-vaapi`'s and `kodecs-mpegts`'s `kodecs-h264` deps (`#467`), aarch64 `just sanitize` (`#496`), and an `x86_64-pc-windows-gnu` compile check in `flake.nix`'s `dev-shell` (rejected: skipping the Windows cross-check or `#496`).
- ✅ Split Verus out into [verus-direct-invocation](/quest/m1/verus-direct-invocation.md), superseding the earlier shared `~/.cache/kodecs/verus` + `cargo clean` target-cache plan with direct `verus` invocation against Nix's prebuilt `libvstd.rlib`/`vstd.vir` (4.79 s cold & warm, zero mutable cache).

Implementation:

1. **macOS `git` in `dev-shell` (`#466`)**:
   - Add `pkgs.git` to `dev-shell`'s `packages` in `flake.nix` so `nix develop` / direnv never hits Apple's `/usr/bin/git` shim under Nix's `DEVELOPER_DIR`.
2. **`kodecs-vaapi` and `kodecs-mpegts` feature hygiene (`#467`)**:
   - Set `default-features = false` on `kodecs-h264` in both `kodecs-vaapi/Cargo.toml` and `kodecs-mpegts/Cargo.toml:23` (matching `kodecs-h265`), and verify `cargo check -p kodecs-vaapi` and `cargo check -p kodecs-mpegts` build without enabling `kodecs-h264/decode` or `kodecs-h264/encode` (confirming `kodecs-h264-harness` remains dev-only).
3. **aarch64 Linux `just sanitize` (`#496`)**:
   - Reproduce the startup `SIGSEGV` on `azure-arm` (`nix develop --command just sanitize` on `kodecs-alsa`/`kodecs-pipewire` vs a trivial `-Zsanitizer=address` binary), isolate whether `-Zbuild-std`, `PIPEWIRE_DLCLOSE`, ASLR/VA-bits (48-bit vs 52-bit on kernel 6.18), or linking causes it, and fix the recipe so aarch64 Linux runs cleanly (or if an upstream kernel/LLVM bug blocks execution on 52-bit VA, fail with an explicit diagnostic and file/link the upstream bug).
4. **Fast Windows cross-target compile check**:
   - Add `targets = [ "x86_64-pc-windows-gnu" ]` to `rust-toolchain` inside `flake.nix` (without changing `rust-toolchain.toml` or Windows MSVC builds) and add a `cargo check --target x86_64-pc-windows-gnu --lib --tests --all-features --locked` step (scoped to changed crates via `just clippy $QUEST_UNITS`, skipping Linux-only C-linking crates if needed — verify `kodecs-alsa`, `kodecs-nvenc`, `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi` all check cleanly as empty/Windows-gated targets, catching regressions like [moq-dev/kodecs#498](https://github.com/moq-dev/kodecs/pull/498) and [moq-dev/kodecs#380](https://github.com/moq-dev/kodecs/pull/380)).
   - Check `nix-cache.yml` / `quest.toml` so the updated `devShells.default` publishes cleanly to `nix.kixel.quest`.
5. **Validation**:
   - Run `nix develop --command just ci`, verify `just sanitize` on both x86_64 and aarch64 Linux, and verify `nix develop --command git --version` on `mini` if reachable (otherwise note macOS check in PR validation).

## Hosts

- linux - verify aarch64 `just sanitize` and `x86_64-pc-windows-gnu` cross-check

## Closes

- [#466](https://github.com/moq-dev/kodecs/issues/466)
- [#467](https://github.com/moq-dev/kodecs/issues/467)
- [#496](https://github.com/moq-dev/kodecs/issues/496)

## Related

- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - if landed first, update `clippy` in `just/gate.just` and `sanitize` in `just/nightly.just`
- [Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell](/quest/m1/verus-direct-invocation.md) - supersedes the Verus caching item previously planned here
