# [S] Preserve stored H.265 PPS across transient incompatible SPS updates

## Goal

In the graduated native Rattle `kodecs-h265` parser, a PPS whose lazy reparse
fails against a transient incompatible SPS update stays stored so slices can
reparse and use it once a compatible SPS returns, without altering
`Parser::get_pps`'s documented contract.

Non-goal: changing `Parser::get_pps`'s lazy-refresh contract (tested by
`a_failed_parameter_set_replaces_its_id` in `kodecs-h265/src/parser.rs`) or
touching handwritten `kodecs-h265` before native Rattle graduation (frozen at
zero drift against `rattle2` until
[kodecs-h265-rattle.md](/quest/m2/kodecs-h265-rattle.md) lands).

## Plan

Verified defect (present in `kodecs-h265/src/parser.rs` today and carried into
graduation unless fixed after the swap):

- **Location**: `kodecs-h265/src/parser.rs:123-139` (`Parser::current_pps`,
  specifically lines `:134-136`):
  ```rust
  let (pps, _) = self.read_pps(&payload).inspect_err(|_| {
      self.active_ppses.remove(&pps_id);
  })?;
  ```
- **State sequence**:
  1. Parse `SPS_A` (`sps_id = 0`) and `PPS 0` (referencing `sps_id = 0`, valid
     under `SPS_A` — e.g., with tile rows/columns fitting `SPS_A`).
  2. Parse `SPS_B` (`sps_id = 0`, e.g., smaller picture dimensions that make
     `PPS 0`'s tiles invalid under `SPS_B`).
  3. Parse a slice header referencing `PPS 0`: `Parser::current_pps(0)` sees
     `!Arc::ptr_eq(sps, &pps.sps)`, reparses `PPS 0` against `SPS_B`, fails, and
     permanently removes `PPS 0` from `self.active_ppses`.
  4. Later, `SPS_A` (`sps_id = 0`) arrives again without resending `PPS 0`,
     followed by a valid slice referencing `PPS 0`.
- **Observable failure**: Every subsequent slice fails permanently with
  `Error::MissingPps(0)` even though `PPS 0` was valid and `SPS_A` returned
  (contradicting the comment at `parser.rs:126` that a PPS outlives an
  unusable SPS so returning the SPS makes it usable again).

Implementation steps:

1. In the graduated `kodecs-h265` parser's `Parser::current_pps`, remove the
   `.inspect_err(|_| { self.active_ppses.remove(&pps_id); })` eviction so a
   reparse error returns `Err` while leaving the stored PPS syntax intact in
   `self.active_ppses` for lazy reparse once a compatible SPS returns. Keep
   `Parser::get_pps`'s existing lazy contract and
   `a_failed_parameter_set_replaces_its_id` unchanged.
2. Add a unit test in `kodecs-h265`: parse `SPS_A` + `PPS 0` -> switch to
   incompatible `SPS_B` + verify `parse_slice_header` fails -> restore `SPS_A`
   without resending `PPS 0` -> verify `parse_slice_header` referencing `PPS 0`
   succeeds again.
3. Verify with `nix develop --command just ci` and `just reference`.

## Hosts

- linux - `just ci`, `just reference`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - freezes handwritten kodecs-h265 at zero drift until native Rattle graduation lands
