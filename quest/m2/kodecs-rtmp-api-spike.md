# [S] Spike: Type Enhanced RTMP capabilities on kodecs-rtmp configs and FourCcSupport

## Goal

Implement as a breaking spike and evaluate while and after implementing whether turning `FourCcSupport` into an enum (`Any | Only(Vec<[u8; 4]>)`) and adding symmetric typed `Capabilities` on `server::Config` and `client::Config` (while keeping `connect_properties` as an optional collision-checked escape hatch) eliminates illegal wildcard/list combinations and deletes raw AMF0 `"videoFourCcInfoMap"` construction in `moq-rtmp`.

Build the full breaking change in a draft PR (no compatibility shims), verify against `moq-rtmp` via an untracked `[patch.crates-io]` override (never committed) plus `just ci`, report the real before/after diff (net LOC delta, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: changing role handoff ([moq-dev/kodecs#509](https://github.com/moq-dev/kodecs/pull/509)) or fixing [moq-dev/kodecs#525](https://github.com/moq-dev/kodecs/issues/525) (player ready on script data before play accepted).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike and evaluate the implemented shape + `moq-rtmp` diff before merging or dropping (rejected: dropping; keeping compatibility shims).
- ✅ Add typed `capabilities: Capabilities` on `server::Config` and `client::Config` while keeping `connect_properties` as an optional raw AMF0 escape hatch for custom fields (refusing key collisions with `capabilities`), rather than deleting `connect_properties` outright (rejected: removing `connect_properties` completely).

Changes to build and evaluate:

1. **Enum `FourCcSupport`** (`kodecs-rtmp/src/capabilities.rs`):
   - Replace `pub struct FourCcSupport { pub any: bool, pub fourccs: Vec<[u8; 4]> }` (which permits redundant/contradictory `any: true` with a non-empty `fourccs` list) with `pub enum FourCcSupport { Any, Only(Vec<[u8; 4]>) }` (defaulting to `Only(Vec::new())`), plus a helper `supports(&self, fourcc: &[u8; 4]) -> bool` (and sorted/deduped normalization on parse/merge).
2. **Symmetric typed `Capabilities` on `server::Config` and `client::Config`** (`kodecs-rtmp/src/capabilities.rs`, `server.rs`, `client.rs`):
   - Add a typed `Capabilities` struct (covering `caps_ex`, video/audio FourCC advertisements with their Enhanced RTMP info-map flags like `CAN_DECODE`/`CAN_FORWARD` or `fourCcList` as appropriate for server vs client) on both `server::Config` and `client::Config`, serializing `videoFourCcInfoMap`, `audioFourCcInfoMap`, `fourCcList`, and `capsEx` inside `kodecs-rtmp`.
   - Keep `connect_properties: HashMap<String, Amf0Value>` for custom non-standard AMF0 fields, refusing or clearly documenting key collisions with `capabilities`-owned keys (`videoFourCcInfoMap`, `audioFourCcInfoMap`, `fourCcList`, `capsEx`) so two sources of truth cannot silently overwrite each other.
3. **Verify & evaluate**:
   - Update unit tests, fuzz targets, and klaw models; run `nix develop --command just ci` and `just interop` if FFmpeg is present.
   - Port `moq-rtmp` (`rs/moq-rtmp/src/server.rs:140-185,3030-3180` and `dial.rs`) locally via an untracked `[patch.crates-io]` override to verify `advertised_connect_properties()` and manual `FOURCC_CAN_FORWARD` / `"videoFourCcInfoMap"` AMF0 serialization disappear.
   - Report in the draft PR: net LOC delta (`kodecs-rtmp` + `moq-rtmp`), before/after call-site diffs, bug classes eliminated, and any friction (e.g., server `videoFourCcInfoMap` bitflags vs client `fourCcList` symmetry), then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.
