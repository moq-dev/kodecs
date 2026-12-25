# [S] Switch merge queue to diff-scoped runs and enable shared public task-cache reads

## Goal

Cut merge-queue wall time and runner-hours on `azure-x64` (`public`) by switching `.github/workflows/queue-build.yml` from unconditional `just ci --all` to diff-scoped `just ci --base "$BASE"` (matching `moq-dev/moq` and `kixel-ai/rind`), adding a daily uncached full Linux x86_64 gate backstop (`just ci --all --no-cache`) to `.github/workflows/nightly.yml`, and setting `[repo] ci = false` in `quest.toml` so CI runners reuse anonymous read-only `task_cache = "public"` passes without adding OIDC write tokens to persistent `public` slots.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` CI speedup audit):

- ✅ Switch `queue-build.yml` to diff-scoped `--base "$BASE"` + set `[repo] ci = false` in `quest.toml` (rejected: keeping `--all` on every candidate; keeping `ci = true`).
- ✅ Keep `queue-build.yml` on `azure-x64` (`[self-hosted, public]`) to preserve x86_64 AVX2/SSE2 SIMD + `global_asm!` and `kodecs-alsa` x86_64 ABI gating on the merge queue (rejected: moving `queue-build.yml` to `azure-arm` with a Nightly x86_64 backstop; running both `azure-arm` and `azure-x64` on every candidate).

Empirical baseline (30d `origin/main` commits `n = 381` + queue logs):
- 21.0% (80/381) of `main` commits touch only docs/quests/workflows (0 crates, 0 root build files), yet currently take up to **68 s** on a cold `public-2` slot because `queue-build.yml` does a shallow checkout and `justfile` forces `--all` whenever `GITHUB_ACTIONS` is set.
- 27.8% (106/381) touch a single leaf crate (e.g. `kodecs-v4l` PR #527 took **74 s** building/testing all 13 crates + 13 `rustdoc`s + `kodecs-h264` `nm`).
- Zero code or tests in `kodecs` read the `CI` environment variable, yet omitting `[repo] ci = false` prevents CI runners from matching local/agent digests in `task_cache = "public"` (only 13 remote task-cache hits recorded in 30 days).

Implementation:

1. **Diff-scoped checkout & base resolution in `.github/workflows/queue-build.yml`**:
   - Update `actions/checkout` to pass `fetch-depth: 0` and `filter: blob:none`.
   - Add a `Resolve diff base` step (matching `moq-dev/moq` and `kixel-ai/rind`): fetch `refs/heads/main` if `refs/remotes/origin/main` is absent, compute `base=$(git merge-base refs/remotes/origin/main HEAD)`, assert it is a 40-char hex SHA, and export `BASE="$base"` to `$GITHUB_ENV`.
   - Change the final step from `exec nix develop --command just ci` to `exec nix develop --command just ci --base "$BASE"`.
   - Keep `permissions: { contents: read }` only — do **not** add `id-token: write` to persistent `public` slots (`quest/docs/github-actions.md`).
2. **Honor `--base` in `justfile`'s `ci` recipe**:
   - Remove the unconditional `if [[ -n ${GITHUB_ACTIONS:-} ]]; then set -- --all "$@"; fi` override in `justfile` so `just ci --base "$BASE"` scopes to changed crates/paths and their dependents (keeping `just ci --all` working when passed explicitly, and falling back to `--all` only if `GITHUB_ACTIONS` is set and neither `--base` nor `--all` was supplied).
   - Update `AGENTS.md` and `justfile` comments describing queue behavior (`queue-build.yml` runs diff-scoped against `origin/main`, with root invalidators `Cargo.toml`/`Cargo.lock`/`flake.*`/`justfile`/`quest.toml` triggering full checks and Nightly's full Linux `gate` job running `just ci --all --no-cache` daily).
3. **Add a daily uncached full Linux x86_64 backstop to `.github/workflows/nightly.yml`**:
   - Currently `nightly.yml` runs `just ci` only on `windows` (where `verify`, `clippy-reference`, and Linux FFI crates skip or compile empty). Add a `gate` job to `nightly.yml` running `exec nix develop --command just ci --all --no-cache` on x86_64 Linux (`runs-on: ${{ github.ref == 'refs/heads/main' && github.repository == 'moq-dev/kodecs' && fromJSON('["self-hosted","public-async"]') || 'ubuntu-latest' }}`, matching `nightly.yml`'s `reference` job with `mbx` cache setup and hosted fallback), so any change affecting a crate or proof through an undeclared `quest.toml` input is caught daily on `main`.
4. **Enable cross-host public task-cache hits in `quest.toml`**:
   - Add `ci = false` under `[repo]` in `quest.toml` (confirming with `grep` that nothing in `kodecs-*/`, `justfile`, or `.github/` expects `CI` inside gate tasks).
   - Audit every `[tests.*]` entry's `paths` and `inputs` in `quest.toml` (plus `[repo] invalidate_all`) to confirm root changes (`Cargo.toml`, `Cargo.lock`, `flake.*`, `nix/`, `justfile`, `quest.toml`, `inputs.txt`, `clippy.toml`, `.github/`) trigger every task they can affect.
5. **Validation**:
   - Run `actionlint`, `zizmor --offline .github`, `quest check`, and `nix develop --command just ci`.
   - Test `quest test --tier gate --base origin/main --query` on a docs-only diff, a single leaf-crate diff, and a `Cargo.toml` diff to verify exact task selection, and confirm `CI=true quest test --tier gate --query` matches the `CI`-unset cache digest.

## Related

- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - if landed first, update `ci` in `just/gate.just` and keep `invalidate_all = ["justfile", "just/gate.just"]` and `inputs/*.txt` intact
- [Eliminate debug-profile double compilation and tail serialization in just test](/quest/m1/fast-test-critical-path.md) - speeds up the tests that do run on affected PRs
- [Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell](/quest/m1/verus-direct-invocation.md) - sets `dev_shell = "verus"` and `"reference-build"` on gate tasks
