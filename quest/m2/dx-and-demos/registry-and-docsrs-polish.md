# [S] Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs

## Goal

Give Linux-only crates and `kodecs-h264` accurate `docs.rs` metadata (Linux target pinning and `doc_cfg` feature badges), hide non-semver `fuzz` and `internals` modules from `--all-features` rustdoc via `#[doc(hidden)]`, complete missing crates.io metadata (`keywords`, `categories`, `readme`), and trim `.crate` tarballs of unused bindgen scripts, driver helper scripts, C headers, and local `clippy.toml` files.

Non-goals: changing `kodecs-vaapi` or `kodecs-mpegts`'s `kodecs-h264` `default-features = false` dependency (already owned by `/quest/m1/dev-shell-verus-and-platforms.md`, `#467`), changing `release-plz` semver checks (owned by `/quest/m1/release-plz-semver-features.md`, `#513`), excluding `kodecs-mpegts/src/fuzz/captures/` (required by `include_bytes!` under `--features fuzz`), or breaking any crate's public API.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` — delegated):

- ✅ Add `[package.metadata.docs.rs]` only where it changes `docs.rs` behavior (Linux target pinning for Linux-only crates and `rustdoc-args = ["--cfg", "docsrs"]` for `kodecs-h264`), add `#[doc(hidden)]` on `fuzz`/`internals` for local `--all-features` docs, complete crates.io metadata, and add verified `exclude` lists in one non-breaking `[S]` quest—leaving `#467` to `/quest/m1/dev-shell-verus-and-platforms.md` and keeping `proptest-regressions/` in `kodecs-srt` plus `src/fuzz/captures/` in `kodecs-mpegts` (rejected: adding no-op `[package.metadata.docs.rs]` tables on crates where docs.rs defaults already build default features only; duplicating `#467`; excluding files required by `include_bytes!`).

Implementation:

1. **Add `[package.metadata.docs.rs]` where it changes `docs.rs` builds**:
   - Linux-only crates (`kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi`): set `targets = ["x86_64-unknown-linux-gnu"]` so `docs.rs` renders the full Linux API instead of empty cross-target stubs.
   - `kodecs-h264/Cargo.toml`: set `rustdoc-args = ["--cfg", "docsrs"]` (leaving `all-features` unset so `docs.rs` builds default features only, excluding `internals`), add `"cfg(docsrs)"` to `[workspace.lints.rust] unexpected_cfgs.check-cfg` in root `Cargo.toml:52`, and add `#![cfg_attr(docsrs, feature(doc_cfg))]` plus `#[cfg_attr(docsrs, doc(cfg(feature = "decode")))]` / `#[cfg_attr(docsrs, doc(cfg(feature = "encode")))]` on the feature-gated items in `kodecs-h264/src/lib.rs` (`verify/lib.rs` includes `syntax/mod.rs` and `decode/mod.rs` directly, leaving Verus unaffected).
2. **Hide internal `fuzz` and `internals` modules from `--all-features` rustdoc**:
   - Add `#[doc(hidden)]` to `pub mod fuzz` in `kodecs-mpegts/src/lib.rs:21`, `kodecs-pipewire/src/lib.rs:109`, `kodecs-rtmp/src/lib.rs:64`, `kodecs-srt/src/lib.rs:75`, and `kodecs-vaapi/src/lib.rs:49` (matching `kodecs-h264/src/lib.rs:52` and `kodecs-h265/src/lib.rs:29`).
   - Add `#[doc(hidden)]` to `pub mod internals` in `kodecs-h264/src/lib.rs:55` and `kodecs-opus/src/lib.rs:10`.
3. **Complete missing crates.io manifest metadata**:
   - `kodecs-alsa/Cargo.toml`: add `readme = "README.md"`, `keywords` (e.g. `["alsa", "audio", "pcm", "linux"]`), `categories = ["multimedia::audio", "os::linux-apis"]`, and `authors`.
   - `kodecs-pipewire/Cargo.toml`: add `readme = "README.md"`, `keywords` (e.g. `["pipewire", "audio", "video", "spa", "linux"]`), `categories = ["multimedia", "os::linux-apis"]`, and `authors`.
   - `kodecs-rtmp/Cargo.toml` & `kodecs-srt/Cargo.toml`: add explicit `readme = "README.md"`.
   - Keep `cargo sort --workspace --check` passing on every edited manifest.
4. **Prune verified non-library files from `.crate` tarballs via `exclude`**:
   - `kodecs-alsa/Cargo.toml`: `exclude = ["bindgen.sh"]`
   - `kodecs-nvenc/Cargo.toml`: `exclude = ["link-driver.sh", "src/sys/linux_sys/bindgen.sh", "src/sys/headers"]` (keeps `LICENSE`; drops unused bindgen headers)
   - `kodecs-pipewire/Cargo.toml`: `exclude = ["bindgen.sh", "pipewire.h", "wrapper.h"]`
   - `kodecs-rtmp/Cargo.toml`: `exclude = ["clippy.toml"]`
   - `kodecs-srt/Cargo.toml`: `exclude = ["clippy.toml"]`
   - `kodecs-v4l/Cargo.toml`: `exclude = ["src/sys/bindgen.sh"]`
5. **Verification**:
   - Run `nix develop --command just ci` and `nix develop --command just semver`.
   - Verify `kodecs-h264` nightly `docsrs` build: `nix develop .#nightly --command env RUSTDOCFLAGS="--cfg docsrs -D warnings" cargo doc -p kodecs-h264 --no-deps --locked`.
   - Verify `cargo package -p <crate> --list --allow-dirty` across all 11 crates and test packaging (`cargo package -p <crate> --allow-dirty`) on the crates with new `exclude` rules to confirm clean tarballs build standalone.

## Hosts

- linux - verify Linux-only crates' `cargo doc` / `cargo package` and `kodecs-h264` Verus + nightly `docsrs` check

## Related

- [Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - owns `#467` (`default-features = false` on `kodecs-h264` in `kodecs-vaapi` and `kodecs-mpegts`)
- [Configure release-plz to semver-check only default features](/quest/m1/release-plz-semver-features.md) - keeps `fuzz` and `internals` outside semver checks
- [Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples](/quest/m2/dx-and-demos/docs-and-examples.md) - sibling README and rustdoc improvements
