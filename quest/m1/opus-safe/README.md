# Opus without unsafe code

## Goal

`kodecs-opus`'s vendored c2rust libopus 1.3.1 internals are replaced in place
by a clean, idiomatic Rust port of libopus 1.6.1's non-ML float core (decoder
first, then encoder), bit-exact to scalar C libopus 1.6.1 on the harness and
keeping `kodecs-opus`'s public API (`Encoder`, `Decoder`, `Mapping`, `Error`,
and `packet`) and moq-audio's public API unchanged. All codec logic compiles
under `#![forbid(unsafe_code)]`, with `unsafe` permitted only in isolated,
benchmark-gated SIMD or DSP kernel modules whose memory contracts are proven
with Verus and checked against a scalar Rust twin.

Not here (permanently out of scope): libopus 1.5/1.6 neural/ML features (DRED,
Deep PLC, OSCE, LACE/NoLACE, neural BWE), 96 kHz Opus HD and 24-bit APIs, new
in-band FEC or public API surface, the browser side (`@moq/watch` decodes
through WebCodecs), and the platform backends (AudioToolbox, Media Foundation).

## Plan

Decided 2026-12-01 (maintainer, /quest-plan), settling the candidate path and
updating the 2026-11-24 safety bar:

- ✅ Path (c) targeting C libopus 1.6.1's non-ML float core: write a clean,
  idiomatic safe-Rust port of libopus 1.6.1 side-by-side inside `kodecs-opus`
  behind its existing safe public API, verified bit-exact against scalar C
  libopus 1.6.1 (`-ffp-contract=off`, no SIMD) at each stage until it replaces
  the vendored c2rust 1.3.1 internals (rejected: (a) converting c2rust 1.3.1
  in place, which locks the crate into a 2019 C-shaped skeleton and forces a
  second migration across 1.4/1.5/1.6.1; (b) adopting `opus-pure` or another
  outside pure-Rust crate, which fail 5.1 surround PLC, scatter `unsafe` SIMD
  inline, and diverge from C 1.6.1; (d) writing clean-room from RFC 6716 and
  RFC 8251 alone, since RFC 6716 makes C libopus normative for float DSP and
  omits the encoder). Keeps `BSD-3-Clause` matching C libopus 1.6.1.
- ✅ Skip libopus 1.5/1.6 ML/DNN features (DRED, Deep PLC, OSCE, LACE/NoLACE,
  neural BWE) permanently: the maintainer does not want ML in `kodecs-opus`.
- ✅ Safety vs performance bar (superseding the 2026-11-24 crate-wide
  `#![forbid(unsafe_code)]` rule): every codec module compiles under
  `#![forbid(unsafe_code)]`; `unsafe` is allowed only in isolated,
  benchmark-gated SIMD or DSP kernel modules whose memory contracts are proven
  with Verus (matching [kodecs-h264](/quest/m1/kodecs-h264/README.md)) and
  checked against a scalar Rust twin (rejected: `#![forbid(unsafe_code)]`
  crate-wide forever; `unsafe` inline inside hot codec loops). The port lands
  pure safe scalar Rust first; benchmark-gated SIMD/Verus kernels follow in
  [opus-speed](/quest/m2/opus-speed.md).
- ✅ Keep the [1.3.1 UB fixes](https://github.com/moq-dev/kodecs/pull/20) in
  `m1` as a short-term bridge so the c2rust 1.3.1 decoder stays Miri-clean while the
  1.6.1 decoder is built (rejected: dropping it and leaving active UB behind
  the published safe API).
- ✅ Landed [kodecs-opus-harness](/kodecs-opus-harness/README.md) as-is
  ([moq-dev/kodecs#19](https://github.com/moq-dev/kodecs/pull/19)), and drop
  its losing spikes and `opus-pure` dependency when porting the shared core, marking
  [CANDIDATES.md](/kodecs-opus-harness/CANDIDATES.md) as historical with the
  chosen path (c) rollout (rejected: reworking PR #19 to trim them before
  merging).
- ✅ Keep the 1.6.1 encoder quests in `m1`, right after the decoder swap, so
  all c2rust code is deleted within `m1` (rejected: moving the encoder to `m2`).

Architecture and staging:

- Build the new safe 1.6.1 implementation in a private `#![forbid(unsafe_code)]`
  module tree beside the vendored c2rust `celt/`, `silk/`, and `src/` modules,
  using owned Rust structs, slices, and fixed stack buffers instead of C
  byte-offset allocations, `varargs`, or per-frame `Vec` VLA emulation.
- Keep float-only (`decode_float` / `encode_float`) and scalar libopus 1.6.1
  floating-point operation order so every stage is verified bit-exact against
  scalar C libopus 1.6.1 in `kodecs-opus-harness`.
- While the decoder is swapped to safe 1.6.1 and the encoder is still on
  c2rust 1.3.1, the wire format stays fully compatible across Opus 1.x and the
  harness holds both C 1.3.1 and C 1.6.1.

History of earlier settled decisions (kept for record; superseded where noted
above):

Decided 2026-12-01 (maintainer, /quest-run,
[moq-dev/moq#10050](https://github.com/moq-dev/moq/pull/10050)): ✅ no `kopus`
pointer release: `kopus` was never published, so Opus ships first as
`kodecs-opus` (rejected: publishing a `kopus` placeholder to reserve the name).
Every kodecs crate is renamed to `kodecs-<codec>` before it is published, so
`kopus` publishes as `kodecs-opus`, starting at 0.1.0.

Decided 2026-11-25 (maintainer, /quest-run): ✅ the safe implementation is
`kodecs-opus` itself, replacing the c2rust internals behind the same crate
(rejected: building a separate safe crate beside `moq-libopus`).

Decided 2026-11-24 (maintainer, /quest-plan): ✅ spike first, then pick from
the four candidates; decoder replaced first since it faces hostile input,
encoder follows; correctness bar requires RFC 8251 vectors under `opus_compare`
plus bit-exactness to the C release ported on moq-audio's streams and loss
patterns.

Moved here from moq-dev/moq (maintainer, 2026-11-29, moq-dev/moq
`quest/m2/kodecs/kopus.md`): each child lands in this repository first, and
the moq-audio half lands in moq-dev/moq once release-plz publishes the
`kodecs-opus` version it needs.

Posting to a repository outside `kixelated`, `kixel-ai`, and `moq-dev` (such
as `xiph/opus`) needs the maintainer's OK first.
