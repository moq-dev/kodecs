# [M] Add scheduled Nightly mutation testing for unproven Rust shells and FFI mocks

## Goal

Run scheduled `cargo-mutants` testing in a dedicated GitHub Actions workflow
(watched by `.github/workflows/report.yml` and `.github/workflows/alert.yml`)
covering the unproven Rust code outside Rattle MIR proofs—FFI mock-driver
suites, H.264 encoder heuristics, and container/protocol Rust shells—exposing
weak tests and dead assertions so agents can refactor and rewrite aggressively
without silent regressions.

Non-goals: running `cargo-mutants` on generated `mir2rs` code (covered by
Rattle MIR proofs + Miri + parity suites) or inside the merge queue (keep the
merge queue fast); chasing 100% kill rates on logging/tracing lines or
untestable GPU-only ioctl/driver branches (exclude `#[ignore]` hardware-only
functions and tracing macros cleanly in `.cargo/mutants.toml`).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Lift `VISION.md`'s old ban on mutation testing and add a scheduled
  `cargo-mutants` workflow targeting unproven Rust shells, FFI mock drivers,
  and encoder heuristics (rejected: leaving mutation testing banned as vanity
  work while >100k LoC of unproven Rust shells and FFI drivers rely solely on
  handwritten tests).

1. **Add `cargo-mutants` to `flake.nix` and `.cargo/mutants.toml`**:
   - Add a `devShells.mutants` shell (or include `pkgs.cargo-mutants` in a
     dedicated shell so default `just ci` shells stay lean).
   - Configure `.cargo/mutants.toml` to skip generated `OUT_DIR` / `src/generated/`
     files, `fuzz/` harnesses, `#[ignore]` hardware-only functions, and pure
     `tracing::*` / `Debug` formatting, while targeting handwritten production
     Rust modules in:
     - FFI mock-tested crates (`kodecs-vaapi`, `kodecs-nvenc`,
       `kodecs-pipewire`, `kodecs-v4l`, `kodecs-alsa`),
     - `kodecs-h264/src/encode/` untrusted Rust heuristics, and
     - container/protocol Rust shells (`kodecs-mp4`, `kodecs-rtsp`,
       `kodecs-mpegts`, `kodecs-srt`, `kodecs-rtmp`, `kodecs-flv`,
       `kodecs-webrtc`).
   - Add a `just mutants [crate]` recipe in `just/nightly.just` so developers
     and agents can run targeted mutation checks locally.
2. **Add `.github/workflows/mutants.yml` and wire watchers**:
   - Shard by crate on a weekly/nightly schedule (e.g. weekly or staggered
     crate rotation so every crate completes comfortably inside job timeouts),
     reusing `setup-mbx` caching and `swole`/Cargo build settings.
   - Emit per-crate caught / missed / timeout counts into
     `$GITHUB_STEP_SUMMARY`, upload `mutants.out/` as an artifact, and fail on
     tool/harness errors (setting initial missed-mutant budgets or tracking
     explicitly after the first baseline pass).
   - Add the workflow's `name:` to both `.github/workflows/report.yml` and
     `.github/workflows/alert.yml` (enforced mechanically by `just lint` at
     `just/gate.just:138-154`).
3. **Baseline audit and verification**:
   - Run `just mutants` locally on at least one FFI crate (`kodecs-vaapi` or
     `kodecs-alsa`) and one protocol shell (`kodecs-flv` or `kodecs-rtsp`),
     fixing any genuine test blind spots surfaced by missed mutants and tuning
     `.cargo/mutants.toml` filters to eliminate false positives.
   - Run `nix develop --command just lint` and `nix develop --command just ci`
     on Linux.

## Hosts

- linux - build `.#mutants` shell, run baseline `just mutants` passes, and run `just ci`.
