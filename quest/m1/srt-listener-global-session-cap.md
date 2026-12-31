# [S] Bound kodecs-srt Listener global caller memory and add ACL/HaiCrypt fuzzing

## Goal

Close the multi-address memory-exhaustion DoS in `kodecs-srt::Listener` by
adding a non-breaking global caller budget (separate caps for unaccepted
`Waiting` vs live/accepted callers, never evicting `Retired` entries early),
redact sensitive `stream_id`/access-control fields in `Debug` output, and add
fuzz targets for `AccessControlList` and HaiCrypt key refresh.

Non-goals: evicting `Retired` callers before their cookie window expires
(which would allow a replayed conclusion to reopen a session under the same
keys); moving `Listener` or `AccessControlList` into Rattle (tracked in
[kodecs-srt](/quest/m2/shrink-rust-shells/kodecs-srt.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Add a safe default global cap with a non-breaking setter on `Listener`,
  counting unaccepted (`Waiting`) and live/accepted callers separately so a
  handshake flood cannot starve live sessions, and refusing new callers at the
  cap without ever evicting `Retired` entries (rejected: breaking
  `Listener::new` signature; evicting `Retired` entries, which weakens
  nonce-reuse protection; conflating already-capped `Refused` entries with
  unbounded `Waiting`/live/`Retired` growth).

1. **Add global caller caps to `Listener` (`kodecs-srt/src/listener/mod.rs:146-152, 475-549, 614-622`)**:
   - Currently `Listener` bounds `CALLERS_PER_ADDRESS = 2` and `max_refused =
     131_070`, but has no global cap on `self.callers: HashMap<SocketAddr,
     Address>` or `self.deadlines: BTreeSet<(Instant, SocketAddr)>` across
     distinct source ports/IPs (e.g. an IPv6 `/64` flood).
   - Add safe default caps with non-breaking setters (e.g. `set_max_waiting` /
     `set_max_callers` or config fields with defaults) tracking unaccepted
     `Waiting` callers separately from live/accepted + `Retired` callers.
   - At the cap, refuse new conclusions cleanly without ever evicting `Retired`
     entries (which must remain until their `2 * COOKIE_BUCKET` window expires).
2. **Redact `stream_id` and access-control values in `Debug` (`kodecs-srt/src/listener/mod.rs:186`, `kodecs-srt/src/access/mod.rs:12-60`)**:
   - Replace derived `Debug` on `Incoming`, `AccessControlList`,
     `AccessControlEntry`, and `StandardAccessControlEntry` with redacted
     `Debug` implementations so SRT stream IDs carrying auth tokens are not
     printed in logs.
3. **Add multi-address exhaustion tests and fuzz targets**:
   - Extend `kodecs-srt/src/listener/model.rs` to test multi-`SocketAddr`
     exhaustion, verifying unaccepted floods cannot consume live capacity and
     `Retired` entries are never evicted early.
   - Add fuzz targets for `AccessControlList` (`access/mod.rs`) and HaiCrypt
     `KeyingMaterialMessage` / `StreamEncryptionKeys::refresh` (wired into
     `.github/fuzz-targets.sh`).
4. **Verification**:
   - Run `nix develop --command just ci`, `just semver kodecs-srt`,
     `just interop`, and `just rattle-package kodecs-srt`.

## Hosts

- linux - run `just ci`, `just semver`, `just interop`, and `just rattle-package`.

## Related

- [kodecs-srt](/quest/m2/shrink-rust-shells/kodecs-srt.md) - `m2` Rust shell shrink for `kodecs-srt`
- [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md) - OOM-free `Allows.antt` certification
