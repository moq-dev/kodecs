# [XS] Expose raw constraint_indicator_flags bytes on kodecs-h265's ProfileInfo

## Goal

Capture and expose the 48-bit `constraint_indicator_flags: [u8; 6]` in bitstream
order on `kodecs-h265`'s `ProfileInfo` across full and pre-VUI SPS parsing (as
well as VPS and sub-layer profiles), with x265, emulation-prevention, and
`inbld` tests, landing as a coordinated `0.3 -> 0.4` semver-breaking change.

Non-goals: removing or renaming the existing individual constraint boolean
fields on `ProfileInfo`, or adding `#[non_exhaustive]` beyond what this change
needs.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#338](https://github.com/moq-dev/kodecs/issues/338)): ✅ add
`pub constraint_indicator_flags: [u8; 6]` directly on `ProfileInfo` in
`kodecs-h265/src/ptl.rs`. Downstream consumer:
[moq-dev/moq#11663](https://github.com/moq-dev/moq/pull/11663) (muxing `hvcC`
and catalog codec strings without unescaping and re-reading the SPS).

- **Capture all 48 bits in `ProfileInfo::read`**:
  - Add `pub constraint_indicator_flags: [u8; 6]` to `ProfileInfo` in
    `kodecs-h265/src/ptl.rs` (`Default` initializes it to `[0; 6]`).
  - Read all 48 constraint bits in bitstream order (from
    `progressive_source_flag` at bit 7 of byte 0 through `inbld_flag` / the
    final reserved bit at bit 0 of byte 5) into `constraint_indicator_flags` and
    derive the existing individual boolean fields from those same 6 bytes so the
    raw bytes and parsed flags cannot drift and reserved bits are preserved.
  - Because `ProfileTierLevel::read` calls `ProfileInfo::read` for both
    `general` and each present `sub_layer`, this automatically covers
    `Vps::parse`, `Sps::parse`, and `Sps::parse_without_vui`.
- **Semver break and workspace coordination**:
  - Neither `ProfileInfo` nor `ProfileTierLevel` is `#[non_exhaustive]`, so
    adding a public field breaks semver (`0.3 -> 0.4`).
  - Land the PR with `!` in its title so `just semver` treats it as an announced
    break and `release-plz` bumps `kodecs-h265` to `0.4.0`. Document the
    `0.3 -> 0.4` change in `kodecs-h265/MIGRATE.md`.
  - Check workspace dependents: neither `kodecs-vaapi` nor `kodecs-mpegts`
    constructs `ProfileInfo` literals, and both `kodecs-vaapi/Cargo.toml`
    (`version = "0.3"`) and `kodecs-mpegts/Cargo.toml` (`version = "0.3.0"`,
    currently `release = false` in `.release-plz.toml`) pin `kodecs-h265` on
    `0.3`. Leave `Cargo.toml` version bumps to the `release-plz` release PR
    (note `dependencies_update = true` only updates `Cargo.lock`, while
    `release-plz` rewrites workspace path dependency versions during the bump;
    verify that the `0.4` release PR updates both `kodecs-vaapi/Cargo.toml` and
    `kodecs-mpegts/Cargo.toml`), and verify both crates and `just semver` pass.
- **Tests**:
  - Add unit tests in `kodecs-h265/src/tests.rs` covering:
    - Both the x265 Main 4:2:2 10 constraint bytes
      `[0x9D, 0x08, 0x00, 0x00, 0x00, 0x00]` and emulation prevention
      (`00 00 03`) inside the 6-byte field by asserting directly on
      `vectors::SPS_SCALING_LIST` (which already carries
      `0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00` in its profile bytes, avoiding
      a duplicate vector).
    - The final `inbld_flag` bit (bit 0 of byte 5) preserved in both
      `constraint_indicator_flags[5] & 1` and `inbld_flag`.
    - `Sps::parse` and `Sps::parse_without_vui` returning identical
      `constraint_indicator_flags` across `vectors::SPSES` and the `inbld`
      case, plus sub-layer `ProfileInfo` coverage (`vectors::SPS_SUB_LAYERS`).
  - Run `nix develop --command just ci`.

## Closes

- [#338](https://github.com/moq-dev/kodecs/issues/338)
