# Rewrite kodecs-vaapi as a thin typed FFI shell over proven Rattle H.265 cores

## Goal

Replace the remaining `cros-codecs` / `cros-libva` legacy inside `kodecs-vaapi`
with proven native-Rattle H.265 stateless cores in `kodecs-h265` (`Dpb<H>` and
packed-header writers, mirroring `kodecs-h264`) and a narrow, `anyhow`-free,
typed `kodecs-vaapi 0.11.0` FFI shell whose C bindings stay 100% private.

Non-goals: extracting AV1 OBU writing (`kodecs-vaapi/src/encode/av1.rs`) into a
speculative crate before a second AV1 encoder exists; rewriting `kodecs-vaapi`'s
runtime `dlopen` loader or adding new codecs (e.g. AV1 decode); introducing a
cross-backend `kodecs-media` umbrella crate.

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`):

- ✅ **Drop `anyhow` completely and hide all raw `VA_*` / `cros-libva` types
  behind typed `vpp` / `dmabuf` helpers** so `kodecs-vaapi`'s bindings are 100%
  private, `Display` stays only as an opaque typed handle (its raw bindgen
  methods become crate-private), `#![expect(unnameable_types)]` in
  `bindings.rs` is deleted, and error ergonomics align with `kodecs-nvenc`
  (rejected: keeping raw `VA_*` / `Surface` / `ImageMut` / `Display::query_*`
  bindgen exports for `moq-video` fixtures; keeping the existing public API
  unchanged).
- ✅ **Move both H.265 `Dpb<H>` and H.265 parameter-set/slice header writing
  into `kodecs-h265` (proven Rattle)**, matching `kodecs-h264`, while keeping
  AV1 OBU writing local in `kodecs-vaapi` until a second AV1 encoder exists
  (rejected: leaving H.265 header writing inside `kodecs-vaapi`; creating a
  speculative Rattle AV1 OBU crate now).
- ✅ **Plan all children directly as `[M]` implementation quests in `m2`**,
  gating the `kodecs-h265` children on
  [kodecs-h265-api-cleanup.md](/quest/m2/kodecs-h265-api-cleanup.md) (PR `#790`)
  and shipping one breaking `kodecs-vaapi 0.11.0` release so `moq-dev/moq`
  migrates once alongside its pending `quest/0.24/kodecs-async-ring/vaapi.md`
  work (rejected: running throwaway spikes first; landing non-breaking internals
  as `0.10.x` and forcing two downstream migrations).
- ✅ **No separate `libva.rs` allowlist-trimming quest**:
  `kodecs-vaapi/bindgen.sh` already uses explicit allowlists (most of
  `libva.rs` is bindgen bitfield accessors and layout assertions). Pruning both
  already-unused allowlist entries and items made unused once raw `VA_*`
  re-exports are hidden happens in
  [typed-api-and-shell.md](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md).

## Related

- [kodecs-h265 API cleanup](/quest/m2/kodecs-h265-api-cleanup.md) - prerequisite `0.6.0` parser layout
- [H.265 DPB](/quest/m2/kodecs-vaapi-rewrite/h265-dpb.md)
- [H.265 header writer](/quest/m2/kodecs-vaapi-rewrite/h265-header-writer.md)
- [typed API and shell](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md)
- [nightly VA-API](/quest/m1/nightly-vaapi.md) - hardware GPU runner validation
