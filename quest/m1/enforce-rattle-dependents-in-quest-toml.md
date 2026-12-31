# [S] Enforce transitive Cargo Rattle dependents in quest.toml

## Goal

Keep `quest.toml` `[tests.rattle].paths` mechanically synchronized with every
workspace crate whose Cargo dependency graph transitively includes a Rattle
crate — adding `kodecs-mediafoundation/` (added to `kodecs-h265` in `#929`) and
any other missing Rattle dependent now, and failing `just lint` via
`just/invariants.py` whenever a future PR adds a Rattle dependency without
updating `[tests.rattle].paths`.

Non-goals: changing `[tests.rattle-package].exclude_units` to package
platform-only FFI crates like `kodecs-mediafoundation` on Linux; rewriting
Quest's own `paths` scoping engine.

## Plan

1. **Update `quest.toml` `[tests.rattle].paths`**:
   - Add `kodecs-mediafoundation/` (and any other transitive workspace Cargo
     dependent of a Rattle crate) to `[tests.rattle].paths` in
     `quest.toml:49-59`, so changes touching only `kodecs-mediafoundation/`
     never skip `[tests.rattle]` before `build.rs` needs MIR.
   - Verify `[tests.rattle-package].exclude_units` keeps platform-only FFI
     crates (`kodecs-alsa`, `kodecs-mediacodec`, `kodecs-mediafoundation`,
     `kodecs-pipewire`, `kodecs-v4l`) properly excluded.
2. **Enforce mechanically in `just/invariants.py`**:
   - Parse workspace member `Cargo.toml` manifests (using the existing
     `tomllib` dependency scanner in `just/invariants.py` — no subprocess
     `cargo metadata` required if workspace-local path/crate edges suffice, or
     resolve workspace member names directly) to compute every workspace crate
     that is a Rattle crate (`snek.toml` present) or transitively depends on
     one (normal, dev, or build dependencies).
   - Parse `quest.toml`'s `[tests.rattle].paths` and fail `just lint` with an
     actionable error naming the missing crate directory whenever a Rattle
     crate or transitive Cargo dependent is not covered.
   - Add positive and negative unit tests in `just/invariants_test.py`
     (covering a direct Rattle crate, a transitive Cargo dependent missing from
     `[tests.rattle].paths`, and an unrelated non-Rattle crate).
3. **Verification**:
   - Run `python -B just/invariants_test.py`, `nix develop --command just lint`,
     `quest test --explain-key rattle` on an isolated `kodecs-mediafoundation/`
     touch, and `nix develop --command just ci`.

## Hosts

- linux - run `just lint` and `just ci`.

## Closes

- [#941](https://github.com/moq-dev/kodecs/issues/941)
