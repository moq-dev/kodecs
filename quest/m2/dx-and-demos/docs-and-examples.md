# [S] Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples

## Goal

Give root and crate READMEs clear first-screen positioning and capability/verification matrices, add a concise root `llms.txt` checked by `just lint`, fix the broken `kodecs_h264::Decoder` doctest and missing `kodecs-opus` doctests, fix `kodecs-mpegts/README.md`'s broken crates.io/GitHub rendering while keeping every README snippet compiled by `cargo test --doc`, and add runnable end-to-end `examples/` for `kodecs-h264` and `kodecs-opus` so both humans and fresh coding agents get working code on the first try.

Non-goals: breaking Rust API changes (tracked in `/quest/m2/kodecs-h264-api-spike.md`), modifying `Cargo.toml` metadata or `docs.rs` config (tracked in `/quest/m2/dx-and-demos/registry-and-docsrs-polish.md`), or adding an unowned standalone eval workspace outside `just ci`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` — delegated):

- ✅ Combine the root/crate README overhaul, root `llms.txt` (with a lightweight `just lint` freshness check pointing at the CI-tested examples and doctests), broken H.264/Opus doc-trap fixes, `ReadmeDoctests` compilation for README snippets, `kodecs-mpegts/README.md` crates.io rendering fix, and runnable `kodecs-h264`/`kodecs-opus` examples into one `[S]` quest with no blockers, leaving API changes to `/quest/m2/kodecs-h264-api-spike.md` and dropping any separate unowned eval workspace outside CI (rejected: maintaining a separate `evals/cold-start/` workspace outside `just ci` that repeats CI-tested examples; blocking docs on the H.264 breaking API spike).

Implementation:

1. **Root `README.md` first-screen overhaul (`README.md`)**:
   - Lead above the fold with concrete differentiators grounded in repo tests: clean-room MIT/Apache-2.0 H.264 with Verus proofs, 99/99 ITU-T H.264.1 bit-exact conformance (noting OpenH264's 43 failures and 9/10 broken High-profile 1080p captures from `kodecs-h264-reference/tests/{conformance,clips}.rs`), sub-frame streaming NAL decoding, `#![forbid(unsafe_code)]` bit-exact Opus 1.6.1 (12/12 RFC 8251 vectors), and zero-build-header runtime-`dlopen` Linux/GPU crates.
   - State explicit scope non-goals (no software AV1/`dav1d`, software H.265, VP9, or AAC software decoder yet).
   - Replace the 3-column table with a concise capability / platform / safety-verification / license matrix covering all 11 published crates, link `llms.txt`, add short quick-start snippets for `kodecs-h264` and `kodecs-opus`, and move contributor Nix/Quest commands below the fold.
2. **Concise root `llms.txt` + `just lint` freshness check (`llms.txt`, `justfile`)**:
   - Add a compact root `llms.txt` covering crate routing, explicit non-goals, critical cold-start invariants across the workspace (H.264 Annex B vs start-code-free `Decoder::unit`, `Encoder::encode` append, post-`flush()` drain + `Err(Error::Incomplete)`, `Config::reorder`, `PlaneRef` `(height - 1) * stride + width`; Opus `Mapping::family0`, `samples * channels`, exact-length PLC slicing, multi-frame `samples_per_frame * frame_sizes.len()`, `lookahead()`, Q7.8 dB gain; H.265 `Cursor<&[u8]>` + manual `Parser` dispatch; VA-API/NVENC whole-AU Annex B & NV12/DMA-BUF/CUDA layouts; MPEG-TS `Demux::drain()`; SRT `Instant::from_elapsed` + `close()`; RTMP raw FLV tag bodies; ALSA/PipeWire `load()`), and links to each crate's README and CI-tested examples.
   - Add a lightweight check in `just lint` (`justfile`) asserting every published workspace crate in `Cargo.toml` (excluding `publish = false` crates) appears in `llms.txt` and every repo-relative path linked in `llms.txt` exists on disk.
3. **Fix `kodecs-h264` doc traps & add runnable example (`kodecs-h264/`)**:
   - Fix `kodecs-h264/src/decode/decoder.rs:80-92`: drain `while let Some(picture) = decoder.next_picture()` **after** `decoder.flush()?` (currently omitted, silently dropping buffered B-frame/DPB pictures).
   - Document clearly in `Decoder` / `PlaneRef` / `Encoder` rustdoc and `kodecs-h264/README.md`: (a) `Decoder::unit` takes one raw NAL **without** its Annex B start code (`split_annex_b` first; a 3-byte `00 00 01` prefix parses as `NaluType::Unspecified(0)` and drops silently), (b) `Encoder::encode` appends to `out` (call `out.clear()` per frame) and `set_rate` stays capped by the initial SPS level's `MaxBR`, (c) `PlaneRef.data` is strided with length `(height - 1) * stride + width` (not `height * stride`), (d) `flush()` queues valid DPB frames before returning `Err(Error::Incomplete)`, and (e) `Config::reorder: Some(0)` avoids full-DPB latency when VUI omits `max_num_reorder_frames`.
   - Add a quick-start snippet to `kodecs-h264/README.md`, wire `#[cfg(doctest)] #[doc = include_str!("../README.md")] struct ReadmeDoctests;` in `kodecs-h264/src/lib.rs`, and add a self-contained runnable example `kodecs-h264/examples/roundtrip.rs` (synthetic I420 frames with `set_rate` and `Signal::LIMITED_BT709` → `Encoder::encode` → `split_annex_b` → piece-by-piece `Decoding::push`/`finish` → stride-safe I420 copy + `flush()` drain, asserting bit-exact equality with `Encoder::reconstruction()`).
4. **Add `kodecs-opus` doctests & runnable example (`kodecs-opus/`)**:
   - Add runnable doctests to `kodecs-opus/src/lib.rs`, `src/safe/multistream.rs` (`Decoder`), `src/safe/encoder/mod.rs` (`Encoder`), and `src/safe/packet.rs`, plus a quick-start snippet to `kodecs-opus/README.md` compiled via `#[cfg(doctest)] #[doc = include_str!("../README.md")] struct ReadmeDoctests;` in `kodecs-opus/src/lib.rs`.
   - Explicitly document the top traps: `Decoder::new(rate, &Mapping::family0(ch)?)` vs `Encoder::new(rate, ch, Application::Audio | Voip)`, returned counts are **samples per channel** (slice `&pcm[..n * ch]`), PLC (`&[]`) conceals `min(pcm.len() / ch, 120ms)` so callers must slice `&mut pcm[..expected * ch]`, multi-frame packet duration is `packet::samples_per_frame * packet::frame_sizes?.len()`, packet scratch buffer sizing for multi-frame packets (`4000` bytes / `1276 * 6`), Q7.8 dB gain units, `decode` (`i16`) soft-clipping vs `decode_float` (`f32`), and `Encoder::lookahead()` handling.
   - Add a self-contained runnable example `kodecs-opus/examples/roundtrip.rs` (synthetic 48 kHz stereo PCM → multi-frame encode with DTX → burst PLC drop with exact-length slice → decode → `final_range` match + `lookahead` alignment).
5. **Fix `kodecs-mpegts/README.md` and normalize `kodecs-vaapi/README.md`**:
   - Replace `#![doc = include_str!("../README.md")]` in `kodecs-mpegts/src/lib.rs:1` with crate-level rustdoc comments (`//! ...`) plus `#[cfg(doctest)] #[doc = include_str!("../README.md")] struct ReadmeDoctests;`, and convert `kodecs-mpegts/README.md` to clean GitHub/crates.io Markdown with no raw `` [`...`] `` brackets or hidden `# Ok::...` lines while keeping its code example compiled and executed by `cargo test --doc`.
   - Replace the draft-era `⚠️ AI GENERATED` banner in `kodecs-vaapi/README.md:3-7` with a factual verification summary matching sibling crates (mock-driver tests, Miri, `klaw` DPB models, fuzzing, and Intel/AMD GPU conformance).
6. **Verification**:
   - Run `nix develop --command just ci` (verifies `just lint` including `llms.txt` freshness, `RUSTDOCFLAGS="-D warnings" cargo doc`, `cargo test --doc` including all three `ReadmeDoctests`, and `--examples` compilation).
   - Run `cargo run -p kodecs-h264 --example roundtrip` and `cargo run -p kodecs-opus --example roundtrip` and verify both exit 0.

## Related

- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - updates the new `kodecs-h264` example, README doctest, and `llms.txt` if the breaking API spike lands
- [Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs](/quest/m2/dx-and-demos/registry-and-docsrs-polish.md) - sibling crate-manifest and `docs.rs` hygiene pass
