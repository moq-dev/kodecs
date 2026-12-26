# [S] Add deny.toml, wire cargo-deny in CI and Nightly, and fix tarball license and exclude gaps

## Goal

Enforce dependency license, ban, source, and RustSec advisory policies across `kodecs` via a root `deny.toml` (offline `licenses bans sources` in the merge gate and live `advisories` in Nightly), ship `LICENSE-APACHE` and `LICENSE-MIT` inside `kodecs-mpegts`'s published `.crate` tarball, exclude `kodecs-srt/proptest-regressions` from its published tarball, and guard publishable crate license-file completeness in `just lint`.

Non-goals: changing any crate's public API or dependencies; rewriting `kodecs-h264-reference`'s C/FFI harness dependencies.

## Plan

Decided 2026-12-26 (maintainer, PR #650):

- ✅ Enforce permissive licenses only (excluding `MPL-2.0` along with GPL/LGPL/AGPL) and `unmaintained = "workspace"` in `deny.toml` (rejected: allowing `MPL-2.0`; `unmaintained = "all"`).

- **Root `deny.toml`**: Add a workspace `deny.toml` aligned with `moq-dev/moq`, `kixel-ai/klaw`, and `kixel-ai/rind`:
  - `[graph] all-features = true`.
  - `[advisories] version = 2`, `yanked = "deny"`, `unmaintained = "workspace"` (direct unmaintained dependencies fail loudly without blocking on transitive dev/harness crates).
  - `[licenses] version = 2`, `confidence-threshold = 0.9`, permissive-only allowlist covering the current clean 86-crate `Cargo.lock` (`Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `MIT`, `Unicode-3.0`, `Unlicense`, `Zlib`), explicitly excluding copyleft/weak-copyleft/incompatible licenses (GPL, LGPL, AGPL, MPL-2.0, SSPL, OpenSSL). (`r-efi` is `MIT OR Apache-2.0 OR LGPL-2.1-or-later` and passes under `MIT` / `Apache-2.0`.)
  - `[bans] multiple-versions = "warn"`, `wildcards = "deny"`, `allow-wildcard-paths = true`.
  - `[sources] unknown-registry = "deny"`, `unknown-git = "deny"`, `allow-registry = ["https://github.com/rust-lang/crates.io-index"]`.
- **Nix dev shell, `quest.toml`, and Nightly wiring**:
  - Add `pkgs.cargo-deny` to `flake.nix`'s shared `dev-shell` (and keep `just/gate.just` / Windows tooling aligned, or gate the `[tests.deny]` task on `os = ["linux", "macos"]` if Windows does not pin `cargo-deny`).
  - Add a fast gate task `[tests.deny]` in `quest.toml` with `phase = "fast"`, `paths = ["Cargo.toml", "Cargo.lock", "kodecs-*/Cargo.toml", "deny.toml"]`, and `run = "just deny"` executing `cargo deny --locked --offline check licenses bans sources`.
  - Add `deny.toml` to `quest.toml`'s `[repo] invalidate_all` or ensure `[tests.deny]` tracks it directly, and add a `just deny-advisories` recipe (`cargo deny --locked check advisories`) run as a job in `.github/workflows/nightly.yml` (which `alert.yml` and `report.yml` already watch).
- **Fix published `.crate` tarball license and exclude gaps**:
  - Copy the root `LICENSE-APACHE` and `LICENSE-MIT` files into `kodecs-mpegts/` so its crates.io tarball includes the Apache-2.0 §4(a) and MIT license texts (currently verified absent in published `kodecs-mpegts-0.3.0.crate`, unlike `kodecs-alsa` and `kodecs-h264`).
  - Add `"proptest-regressions"` to `exclude` in `kodecs-srt/Cargo.toml` (`exclude = ["clippy.toml", "proptest-regressions"]`) so proptest seed files stop shipping in `kodecs-srt`'s published `.crate` tarball (currently verified present in `kodecs-srt-0.7.0.crate`).
- **Prevent regression in `just/gate.just`**:
  - Extend `just lint` so every publishable crate (`publish != []` in `cargo metadata --no-deps --locked`) is checked to carry existing, non-empty crate-local `LICENSE*` file(s) matching its declared `license` field (`LICENSE-APACHE` and `LICENSE-MIT` for `MIT OR Apache-2.0`; `LICENSE` for single-license crates). Do **not** require byte-equality with root license files so forked crates keep their upstream copyright notices intact (for example `kodecs-alsa/LICENSE-MIT` carries the `alsa-rs` copyright notice).
- **Validation**:
  - Verify `cargo package --locked --no-verify --list -p kodecs-mpegts -p kodecs-srt` confirms `LICENSE-APACHE` and `LICENSE-MIT` are packaged in `kodecs-mpegts` and `proptest-regressions/` is absent from `kodecs-srt`.
  - Verify `cargo deny --locked --offline check licenses bans sources`, `cargo deny --locked check advisories`, and `nix develop --command just ci`.

## Related

- [Audit dependencies](/quest/m2/audit-deps.md) - monthly dependency audit builds on the enforced `deny.toml` policy
