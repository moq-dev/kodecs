# [M] Build zero-copy ISOBMFF box cursor, lazy table views, and >4 GiB writer

## Goal

`kodecs-mp4` provides a proven native Rattle zero-copy, depth- and
cycle-bounded ISOBMFF box cursor, lazy table views, and >4 GiB-capable box
writer behind a thin Rust API shell (reconciling `kixel-ai/rattle2`'s non-MoQ
ISOBMFF core with `kixelated/mp4-atom`'s field logic and fixtures) without
`Any`, I/O traits, or unused box families, while crates.io tarballs build
offline with plain `cargo` and no `snek`.

Non-goals: exposing a general-purpose public `boxes` module replacing
`mp4-atom`; duplicating per-codec configuration parsers owned by sibling
`kodecs-*` crates; adding async or `std::io` traits; publishing to crates.io.

## Plan

Settled (2026-12-25, maintainer, `/quest-import` + brainstorm on
[#540](https://github.com/moq-dev/kodecs/issues/540), building on
`moq-dev/moq#13793`):

- ✅ Fork `mp4-atom` into `kodecs-mp4` using a clean-sheet zero-copy box cursor
  and lazy borrowed table views—porting battle-tested field logic and fixtures
  from `kixelated/mp4-atom` v0.18.0 (`MIT OR Apache-2.0`), dropping `Any`, I/O
  traits, HEIF, and iTunes bloat, fixing >4 GiB box encoding, and structurally
  eliminating `moq-mux`'s 621-line `fmp4/metadata.rs` shadow pre-scanner
  (rejected: keeping `mp4-atom`'s owned `Any` struct tree; running a throwaway
  comparison spike first; wrapping external `mp4-atom`).
- ✅ Keep `kodecs-mp4`'s public API focused on the high-level sans-IO MP4/fMP4
  engine plus minimal typed init/fragment inspection helpers for `hang` and
  `moq-hls`, keeping internal box layout private (rejected: exposing a full
  general-purpose low-level `boxes` module replacing `mp4-atom` directly).

Settled (2026-12-25, maintainer, `/quest-plan` — delegated after `mp4-atom`
v0.18.0 safety, API, and DX audit):

- ✅ Fold audited `mp4-atom` safety invariants, misuse-proof APIs, fuzzing, and
  cold-start docs/packaging polish directly into the four `kodecs-mp4` quests
  rather than adding extra blocking quests (rejected: adding a 5th
  hardening/docs quest gating publish; patching `mp4-atom` upstream instead of
  hardening `kodecs-mp4`).
- ✅ Parse bounded QuickTime `wave` and non-recursive 3-level `esds`
  (`0x03 -> 0x04 -> 0x05`) container framing inside `box-core` to extract raw
  `AudioSpecificConfig` bytes while keeping all codec-specific configuration
  payloads (`avcC`/`hvcC`/`av1C`/`vpcC`/`dOps`/`dfLa`/ASC) as raw bytes for
  sibling crates (rejected: leaving `esds` opaque for every caller to re-parse;
  porting `mp4-atom`'s recursive `Descriptor::decode`; duplicating codec config
  parsers inside `kodecs-mp4`).
- ✅ Enforce strict wire semantics on decode and encode while staying lossless on
  unknown `stsd` sample entries and `st3d`/`sv3d` spatial children (skipping
  unrecognized general boxes by header offset with zero allocation) (rejected:
  permissive decode accepting unknown `FullBox` versions or non-zero interior
  padding; retaining all unknown boxes as owned `Vec<u8>`; failing to re-encode
  unknown `stsd` sample entries).

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Write `kodecs-mp4` in native Rattle via `snek` (gated on
  [kodecs-h265 graduation](/quest/m2/kodecs-h265-rattle.md) for the shared
  `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs`
  materialization), reconciling and graduating the pure non-MoQ ISOBMFF/fMP4
  modules from `kixel-ai/rattle2` (`moq_mux_core`'s `fmp4.rt`, `edit.rt`,
  `time.rt`, `whole.rt`, `written.rt`; `mux_init`; `mux_write`; `mux_timing`;
  `mux_cut`) while keeping MoQ catalog/broadcast crates (`mux_catalog`,
  `mux_carry`, `mux_order`, `mux_scale`, `mux_sets`, `mux_size`) in
  `moq-dev/moq` (rejected: writing `kodecs-mp4` in handwritten Rust first and
  porting it later; converting only `kodecs-flv` to Rattle).

Implementation:

- **Native Rattle core, workspace crate, safety boundary, and licensing**:
  implement the box cursor, lazy table views, `wave`/`esds` extractor, and >4 GiB
  box writer as proven `#![total]` / `#![never_panics]` native Rattle `.rt`
  modules (zero `unsafe` in `.rt`; starting from and reconciling
  `rattle2/rattle/moq_mux_core/src/{fmp4,whole,written}.rt` with the audited
  `mp4-atom` v0.18.0 field rules below, setting `targets = ["host", "asan",
  "wasm32", "armv7"]` in `snek.toml` so 32-bit `wasm32` builds stay clean),
  wrapped by thin Rust public API shell modules guarded with per-module
  `#[forbid(unsafe_code)]` alongside the isolated generated `mir2rs` runtime
  (unless the runtime lives in a separate crate, matching `kodecs-h265`'s
  graduated-Rattle trust boundary, with `.rs` materialized in crates.io tarballs
  so downstream `cargo` builds need no `snek` and no network).
  - Add `kodecs-mp4` to root `Cargo.toml` (`members` and `default-members`)
    inheriting workspace `edition`, `license` (`MIT OR Apache-2.0`),
    `repository`, `rust-version`, and `lints`, preserving upstream copyright
    and license notices from `kixelated/mp4-atom` v0.18.0. Add a `[[package]]`
    entry for `kodecs-mp4` with `release = false` in `.release-plz.toml` (not
    `publish = false` in `Cargo.toml`, per `.release-plz.toml`, since Trusted
    Publishing cannot create a crate and `publish = false` also blocks the
    manual first publish). If
    `/quest/m2/dx-and-demos/docs-and-examples.md`'s `just lint` `llms.txt` check
    has landed, ensure it also skips `.release-plz.toml` `release = false`
    crates so unreleased `kodecs-mp4` does not trip `just lint` before
    `writer.md` publishes it.
  - Keep the handwritten Rust wrapper files free of `unsafe` and panicking
    indexing/arithmetic
    (`#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::arithmetic_side_effects))]`),
    isolate the generated `mir2rs` runtime module, and expose
    `#[doc(hidden)] pub mod fuzz` (matching `kodecs-mpegts`).
  - Provide a pure sans-IO `Error` deriving `Debug, Clone, PartialEq, Eq` with
    handwritten `fmt::Display` + `std::error::Error` (no `thiserror` proc-macro,
    no `std::io::Error`, no dead variants, formatting `FourCC` in `TooLarge` /
    framing errors).
  - Forbid unchecked `.len() as u8/u16/u32` casts and silently-truncating
    integer wrappers (`mp4-atom/src/types.rs:118-123,155-159`'s `u24`/`u48`);
    use `try_from` and checked arithmetic throughout.
- **Drop `mp4-atom` bloat**: delete `Any` (~150 variants, ~25 KB debug stack
  frames at `mp4-atom/src/atom.rs:20`, `thread_local! DEPTH`),
  `ReadFrom`/`ReadUntil`/`ReadAtom`/`WriteTo`, `tokio`, `serde`, `num`,
  `pastey`, `derive_more`, `tracing`, custom `Buf`/`BufMut`, HEIF/AVIF
  still-image boxes (`pitm`/`iloc`/`iinf`/`iprp`/`ipco`/`ipma`/`iref`/`idat`,
  etc.), iTunes `ilst` tags, and niche entries
  (`uncv`/`mebx`/`evte`/`samr`/`camm`/`urim`/`ainf`/`prft`/`mfra`/`senc`/`subs`/
  `cslg`/`sbgp`/`sgpd`).
- **Focused box set & zero-alloc skipping**: keep only the ~35–45 ISOBMFF boxes
  needed by media, captions/subtitles (`wvtt`/`tx3g`/`metx`/`stpp`), chapters
  (`chpl` and QuickTime `tref`/`chap`), and spatial metadata (`st3d`/`sv3d`).
  Skip unknown boxes by header offset with zero allocation (never
  `Any::Unknown(FourCC, Vec<u8>)`).
- **32-bit-safe headers, bounded zero-copy cursor, and lazy views**:
  - Represent box headers with `u64` sizes/offsets and explicit header length
    (`BoxHeader { kind: FourCC, size: Option<u64>, header_len: u8 }`, `8` or
    `16`)—never `usize::try_from(size)` (`mp4-atom/src/header.rs:108`)—so
    >4 GiB `mdat` headers work cleanly on 32-bit targets (`wasm32`, `i686`) and
    `mp4::Index` needs no hand-rolled header reader.
  - Implement a flat, depth- and cycle-bounded `BoxRef<'a> { kind, body: &'a [u8] }`
    cursor with explicit nesting bounds (no `thread_local!`).
  - Provide lazy borrowed table views (`TrunView<'a>`, `SttsView<'a>`,
    `StscView<'a>`, `StszView<'a>`, `StssView<'a>`, `StcoView<'a>`,
    `Co64View<'a>`, `CttsView<'a>`, `ElstView<'a>`) that check byte bounds up
    front and iterate on demand so hostile counts never allocate proportionally
    to untrusted fields.
  - Parse QuickTime `wave` (`mp4-atom/src/moov/trak/mdia/minf/stbl/stsd/mp4a/mod.rs:69-83`)
    with strict child-length/trailing checks and extract raw
    `AudioSpecificConfig` bytes from `esds` using a flat non-recursive 3-level
    `EsDescriptor (0x03) -> DecoderConfig (0x04) -> DecoderSpecific (0x05)`
    parser enforcing `<= 4`-byte base-128 lengths (making
    `mp4-atom/src/moov/trak/mdia/minf/stbl/stsd/mp4a/esds.rs:99-123`'s unbounded
    descriptor recursion stack overflow unrepresentable). Keep all other sample
    entry codec configurations (`avcC`/`hvcC`/`av1C`/`vpcC`/`dOps`/`dfLa`) as
    raw bytes rather than duplicating sibling `kodecs-*` parsers.
- **Audited `mp4-atom` v0.18.0 wire bugs & misuse traps NOT to port**:
  - Reject unknown `FullBox` versions on decode instead of accepting `1..=255`
    on version-0 boxes (`mp4-atom/src/atom_ext.rs:46-54`'s `Ext for ()`).
  - Parse QuickTime sound sample description v2 `f64` sample rate and `u32`
    channel count instead of discarding them
    (`mp4-atom/src/moov/trak/mdia/minf/stbl/stsd/audio.rs:49-56`).
  - Reject conflicting `trun` flags (`first_sample_flags_present && sample_flags_present`,
    ISO/IEC 14496-12 §8.8.8.3; avoids `mp4-atom/src/moof/traf/trun.rs:242-249`
    misaligning sample 0 by 4 bytes).
  - Represent constant-size `stsz` runs with `NonZeroU32` so callers cannot
    encode `size == 0` (the variable-size sentinel,
    `mp4-atom/src/moov/trak/mdia/minf/stbl/stsz.rs:6,49-52`).
  - Test `(byte & 0x80) != 0` for `colr` `nclx` `full_range_flag` (not `== 0x80`,
    `mp4-atom/src/moov/trak/mdia/minf/stbl/stsd/colr.rs:57`).
  - Validate encode invariants loud: reject `Some(u64::MAX)` duration sentinels
    in `mvhd`/`tkhd`/`mdhd` (`mp4-atom/src/moov/trak/mdia/mdhd.rs:64-67`),
    validate 3-letter lowercase ASCII `[a-z]{3}` `iso639` language codes
    defaulting to `"und"` (`mp4-atom/src/iso639.rs:11-16`), and reject interior
    `\0` in null-terminated strings (`mp4-atom/src/coding.rs:228-233`, avoiding
    redundant `CString` allocation on decode).
  - Inside container boxes, tolerate only all-zero `< 8`-byte trailing padding
    rather than swallowing arbitrary non-zero bytes
    (`mp4-atom/src/buf.rs:69-74`).
  - Dispatch `stsd` sample entries directly by `BoxHeader` (no global decode +
    re-encode) and preserve unknown entries (`tmcd`, `dvh1`, etc.) verbatim as
    `(FourCC, &[u8])` / raw bytes on round-trip instead of failing with
    `Error::UnknownCodec` (`mp4-atom/src/moov/trak/mdia/minf/stbl/stsd/mod.rs:305`);
    store kept/unknown `st3d`/`sv3d` spatial children as raw `(FourCC, bytes)`
    with derived `Eq` (no manual `impl Eq`,
    `mp4-atom/src/moov/trak/mdia/minf/stbl/stsd/spatial.rs:43`).
  - Use spec-valid constructors rather than spec-invalid `Default` traps
    (avoiding `mvhd` rate/volume = 0, `tkhd` disabled, `mdhd` language = `""`,
    `data_reference_index = 0`).
- **Exact-size, rollback-safe >4 GiB box writer**: replace `mp4-atom`'s 4-byte
  placeholder patching (`buf.rs:107-122`, 4 GiB TODO at `atom.rs:64`) with
  upfront exact `encoded_size()` calculation, 64-bit extended-size (`largesize`)
  headers, rollback-safe output writes (a failing encode leaves the caller's
  buffer unchanged), and streaming `mdat` writes (no `Mdat { data: Vec<u8> }`).
- **Minimal public inspection helpers**: keep internal box types private,
  exposing only the minimal typed init/fragment header helpers needed by `hang`
  (`fmp4::Wire::from_init`, `msf::consumer::cmaf_moov`) and `moq-hls`, with
  codec-agnostic visual/audio metadata accessors (dimensions, `colr`, `pasp`,
  `spatial`, sample rate/channels, raw codec config bytes) so downstream callers
  avoid duplicating multi-codec `match` arms.
- **Verification**: prove the `.rt` modules via `snek` on x86-64 Linux, verify
  `cargo package` builds offline with plain `cargo` and no `snek`, port
  `kixelated/mp4-atom` fixtures, add `decode -> encode -> decode` round-trip
  idempotence property tests over the kept box set plus preserved unknown
  `stsd` entries and `st3d`/`sv3d` children, add regression tests for every
  audited `mp4-atom` bug above (nested `esds` `0x03`/`0x04` stack attack,
  QuickTime sound v2, `trun` flag conflict, unknown `FullBox` versions, `colr`
  `nclx` flag bit, `stsz` zero-size sentinel, `iso639`/interior-NUL, non-zero
  interior trailing bytes, unknown `stsd` sample-entry round-trip), add >4 GiB
  extended-size header/layout tests safe on 32-bit `usize`, and register
  hostile-input fuzz targets (ported from `moq-mux`'s `fmp4/metadata.rs` attack
  vectors) in `.github/workflows/fuzz.yml` with `tests/fuzz.rs` replay.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes the shared `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs` materialization in `flake.nix`, `justfile`, `quest.toml`, and workflows

## Related

- [Drop tracing-attributes and remove thiserror from single-error crates](/quest/m2/dep-trim/proc-macros-and-thiserror.md) - shared zero-proc-macro handwritten error convention
- [Gate wasm32-unknown-unknown compilation for pure-Rust codecs](/quest/m2/dx-and-demos/wasm32-compile-gate.md) - 32-bit-safe `u64` box headers keep `kodecs-mp4` WASM-clean
- [#540](https://github.com/moq-dev/kodecs/issues/540)
