# [S] Bump swole pin to v0.5.0 and validate schema v6 bench reports

## Goal

Upgrade `kodecs`'s pinned `swole` CLI and workspace `swole` dev-dependencies
from `0.3.0` to `0.5.0` once `kixel-ai/swole` publishes `cargo-swole-v0.5.0`,
updating `.github/workflows/nightly.yml`'s `bench-report` reader (and any
affected benchmark harnesses and `scripts/bench-report.sh`) to validate schema
v6 fail-closed with fixture tests.

Non-goals: keeping a dual v4/v6 reader in `.github/workflows/nightly.yml`
(`bench-report` downloads only same-run `bench-report-*` artifacts, with no
historical v4 retention); bumping to `0.4.0` (which emits schema v5 while
`0.5.0` is already staged in `kixel-ai/swole#518`); or relaxing fail-closed
rejection of unknown schema versions, verdicts, reasons, or malformed bounds.

## Plan

1. **Bump `swole` CLI and workspace dev-dependency pins atomically**:
   - Update `flake.nix:32-33` (`github:kixel-ai/swole/cargo-swole-v0.3.0` ->
     `cargo-swole-v0.5.0`) and `flake.lock:238` via `nix flake update swole`.
   - Update all 9 workspace `Cargo.toml` dev-dependencies from `swole = "0.3.0"`
     to `swole = "0.5.0"` and refresh `Cargo.lock`:
     - `kodecs-aac-harness/Cargo.toml:15`
     - `kodecs-aec-harness/Cargo.toml:14`
     - `kodecs-h264-harness/Cargo.toml:22`
     - `kodecs-h264-reference/Cargo.toml:32`
     - `kodecs-mpegts/Cargo.toml:44`
     - `kodecs-opus-harness/Cargo.toml:25`
     - `kodecs-opus/Cargo.toml:41`
     - `kodecs-rtmp/Cargo.toml:49`
     - `kodecs-srt/Cargo.toml:65`
   - Note that `.github/workflows/nightly.yml:349-354` already compares `swole`
     `MAJOR.MINOR` between base and head in `Cargo.lock` and falls back to
     measuring `HEAD` alone across wire-incompatible versions.
2. **Audit benchmark harnesses for `swole 0.5.0` breaking changes**:
   - Audit every workspace benchmark target for `swole 0.5.0` harness changes —
     specifically `Peak` split from `Counter` and counter-consistency validation
     (`kixel-ai/swole#531`), rejected unpolled futures and invalid throughput
     declarations (`kixel-ai/swole#532`), and constant-folded benchmark body
     rejection (`kixel-ai/swole#533`).
   - Specifically inspect `LATENCY`, `LATENCY_MAX`, and `DELAY_MAX` in
     `kodecs-h264-reference/benches/decode.rs:26,44-46,106-107` and
     `LATENCY_FIRST`, `LATENCY_LAST`, `LATENCY_MAX`, and `DELAY_MAX` in
     `kodecs-h264-reference/benches/encode.rs:31,111-114,150-151`, migrating
     max/peak metrics to `Peak` where appropriate and confirming
     `scripts/bench-report.sh:135-136` still reads the emitted detail keys
     (`latency_ns`, `latency_max_ns`, `delay_units_max`).
3. **Update `.github/workflows/nightly.yml` `bench-report` to schema v6 fail-closed and verify `scripts/bench-report.sh`**:
   - Update `.github/workflows/nightly.yml:554-617` (`bench-report` job;
     `563-566` downloads only same-run `bench-report-*` artifacts, `578-613`
     runs the `jq` filter), using `kixel-ai/swole`'s
     `.github/workflows/check.yml:137-158` and `docs/reference.md:658-710` (from
     `kixel-ai/swole#535`) as upstream reference:
     - Require `.schema_version == 6` (schema-6-only; fail closed on any other
       version, non-`"bench"` mode, empty `benchmarks`, or mismatched `base`).
     - Dispatch on `$change.verdict` and `$change.reason` *before* asserting
       numeric `value`/`lower`/`upper` bounds:
       - `unchanged`: require `unit == "head/base"` and valid numeric bounds
         (`lower <= value <= upper`); omit from the directional change list.
       - `inconclusive`: require `unit == "head/base"` and valid numeric bounds;
         keep distinct from `unchanged` and non-directional (never coerced to
         `slower`/`faster` or `unchanged`).
       - `slower` / `faster`: require `unit == "head/base"` and valid numeric
         bounds; render directional summary rows.
       - `unresolved`: validate `$change.reason` against the explicit allowlist:
         - `timer_changed`: permit omitted (`null`/absent) ratio and interval
           bounds, rejecting malformed non-null types.
         - `mixed_window`: require valid diagnostic numeric bounds and
           `($windows | sort) == ["call", "sample"]`.
         - `short_per_call_window`: require valid diagnostic numeric bounds and
           `$windows == ["call", "call"]`, rendering `clock_overhead_ns` context
           (handling both positive and zero/absent `clock_overhead_ns`).
         - `throughput_changed`: require valid diagnostic numeric bounds
           (`unit == "head/base"` and numeric `value`/`lower`/`upper`) and
           render an unresolved throughput-changed line.
       - Fail closed via `error(...)` on any unknown `schema_version`, unknown
         `verdict`, unknown `reason`, or missing/non-numeric/inverted/malformed
         bounds.
   - Extract the `bench-report` `jq` logic into a script under `.github/` with
     a fixture test suite wired into `just lint` (`just/gate.just:155-157`,
     matching `.github/report-run.sh` and `.github/report-run.test/test.sh`) so
     `just ci` keeps the schema v6 fixture matrix green continuously.
   - Verify `scripts/bench-report.sh:57-58,132-167` parses schema v6 standalone
     `h264-bench.json` and `opus-bench.json` reports cleanly.
4. **Verification**:
   - Run the `.github/` `bench-report` fixture suite (via `just lint`) covering
     every v6 verdict (`slower`, `faster`, `unchanged`, `inconclusive`), every
     `unresolved` reason (`mixed_window`, `short_per_call_window` with and
     without `clock_overhead_ns`, `timer_changed` with omitted ratio/interval,
     `throughput_changed` with diagnostic numeric bounds), malformed/missing/
     non-numeric/inverted bounds, and unknown `schema_version`/`verdict`/
     `reason` (verifying non-zero failure on every invalid case).
   - Run a real `nix develop --command swole bench --report` (or
     `nix develop .#bench --command swole bench --report` per `flake.nix:358,370`
     for reference/harness crates) against a workspace benchmark target and
     feed the report into the `bench-report` reader, verify
     `nix develop .#bench --command swole list -- --workspace --benches --locked`,
     run `just bench` on affected crates, smoke-check `scripts/bench-report.sh`'s
     `jq` queries against v6 standalone reports, and run
     `nix develop --command just ci`.

## Hosts

- linux - update `flake.lock`, run `swole bench --report`, fixture checks, and `just ci`.

## Waiting

- kixel-ai/swole: release `cargo-swole-v0.5.0` (tracked in `kixel-ai/swole#518`) and publish `swole 0.5.0` on crates.io; verify with `gh release view cargo-swole-v0.5.0 -R kixel-ai/swole` and crates.io index for `swole 0.5.0`.

## Closes

- [#816](https://github.com/moq-dev/kodecs/issues/816)

## Related

- [kixel-ai/swole#535](https://github.com/kixel-ai/swole/pull/535) - schema v6 report format
- [kixel-ai/swole#518](https://github.com/kixel-ai/swole/pull/518) - cargo-swole-v0.5.0 release PR
- [kixel-ai/swole#531](https://github.com/kixel-ai/swole/pull/531) - Peak split from Counter
