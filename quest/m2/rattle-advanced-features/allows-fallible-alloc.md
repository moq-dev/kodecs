# [M] Prove OOM-free container and protocol cores with specs/Allows.antt (fallible_allocations)

## Goal

Certify `kodecs-mp4`, `kodecs-srt`, `kodecs-rtsp`, and `kodecs-rtmp` under
`specs/Allows.antt` (`fallible_allocations` — no system calls and no
out-of-memory aborts anywhere in `.rt`), while deleting avoidable tiny header
allocations in `kodecs-mp4` and replacing O(n) `Vec::insert(0)`/`remove(0)`
shifts in `kodecs-srt/src/queue.rt` with `VecDeque`.

Non-goals: introducing `arena::Arena` / `bump` (blocked upstream on
[kixel-ai/snek#661](https://github.com/kixel-ai/snek/issues/661)); changing
public Rust error enums or typestate APIs beyond surfacing `OutOfMemory` /
existing allocation errors cleanly (avoid colliding with
[kodecs-mp4](/quest/m2/anti-misuse-apis/kodecs-mp4.md) and
[kodecs-rtsp](/quest/m2/anti-misuse-apis/kodecs-rtsp.md)); or porting the
remaining unported Rust engines in `kodecs-mpegts`.

## Plan

All required fallible APIs (`Vec::try_reserve` / `try_push` / `try_zeroed`,
`VecDeque`, `BTreeMap`, `BTreeSet`, `String`, `Box` fallible methods and
`RattleDescriptions.Mode.fallible_allocations`) exist on pinned `snek-v0.2.0`
(matching `rattle/slab_store/specs/Allows.antt` in `kixel-ai/snek`):

1. **Shared OOM state-integrity rule**:
   - Every converted `&mut self` function that can return an allocation error
     must preserve state consistency on failure: pre-reserve (`try_reserve`)
     before mutating fields, roll back mutations via `do { ... } finally { ... }`,
     or poison the session/connection fail-closed. In particular, in
     `kodecs-srt/src/receive.rt` (`report`, which updates `loss.since = now`
     before pushing ranges to `found`) and `kodecs-srt/src/send.rt` (`report`,
     which inserts losses while building its result), reserve output capacity
     first or restore state on allocation failure so losses are never silently
     dropped or deferred by a full RTT.
2. **`kodecs-mp4`**:
   - Replace the 8/16-byte heap `Vec<u8>` in `kodecs-mp4/src/wire.rt:144`
     (`write_header`, called on every emitted box across `init.rt`, `text.rt`,
     `movie.rt`, `mux.rt`, `record.rt`, `chapter.rt`) with a fixed stack return
     `([u8; 16], usize)`, and convert `metadata.rt:87` (`write_timing`,
     `<= 112` bytes) off temporary heap allocation where clean.
   - Switch remaining dynamic allocations across all allocating modules
     (`stream.rt`, `index.rt`, `record.rt`, `repair.rt`, `mux.rt`, `init.rt`,
     `chapter.rt`, `movie.rt`, `text.rt`, `metadata.rt`, `entry.rt`) to
     fallible `try_*` allocations propagating an allocation error, and add
     `kodecs-mp4/specs/Allows.antt` with `("", fallible_allocations)` (plus
     `no_more` prefixes for pure zero-alloc modules like `edit` and `table`).
3. **`kodecs-srt`**:
   - Replace `entries: Vec<Entry>` with O(n) `entries.insert(0, ...)` and
     `entries.remove(0)` in `kodecs-srt/src/queue.rt:92,143,222` with
     `VecDeque<Entry>`, updating `proofs/Queue.antt` accordingly.
   - Convert heap allocations across all allocating modules (`receive.rt`
     including its loss `BTreeMap` and `Vec` outputs, `send.rt`, `ring.rt`,
     `lost.rt`, `feedback.rt`, `control.rt:65-70,170-175`,
     `extension.rt:78-92`, `callers.rt`, `engine.rt`) to fallible `try_*`
     methods upholding the reserve-before-mutate / rollback rule above, and
     add `kodecs-srt/specs/Allows.antt` with `("", fallible_allocations)`
     (and `no_more` prefixes for pure arithmetic modules such as `clock`,
     `numbers`, `pace`, `rate`, `status`).
4. **`kodecs-rtsp` and `kodecs-rtmp`**:
   - Convert bounded dynamic allocations (`MAX_BYTES = 65535`, `MAX_STREAMS = 128`,
     `MAX_ASSEMBLY = 64 MiB`, `MAX_REPLY = 256 KiB`) in `kodecs-rtsp` and
     `kodecs-rtmp` (`chunk.rt`, `capabilities.rt`, `amf0.rt` encoders at
     L290-377 which push to `out: &mut Vec<u8>`, `handshake.rt` — or switch
     `handshake.rt:32`'s fixed 1528-byte `random` to `[u8; 1528]` / fallible
     `Box`) to `try_*` and add `specs/Allows.antt` with
     `("", fallible_allocations)` plus `no_more` prefixes for genuinely
     zero-alloc RTMP modules and functions (`serializer`, `io`, `header`,
     `connection`, `server`, `client`, and `amf0` **decode** functions only,
     excluding `amf0` encoders).
   - Note: if a specific `std` container method (`BTreeMap` / `VecDeque`)
     lacks a proven fallible variant on pinned Rattle `3237c1496b`, document the
     exact gap, scope `Allows.antt` to the proven functions (`no_more` /
     `fallible_allocations` prefixes), and file a concrete issue on
     `kixel-ai/rattle`.
5. **Verification**:
   - Prove all four crates on Linux (`just rattle-prove`), commit refreshed
     `mir/` records, run `nix develop --command just ci`, `just rattle-package`,
     `kodecs-mp4/tests/fmp4_alloc.rs`, `kodecs-rtmp` and `kodecs-srt` `klaw`
     model tests, and fuzz corpus replays.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Related

- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - companion `no_more` certification for zero-alloc cores
- [kodecs-mp4 anti-misuse API](/quest/m2/anti-misuse-apis/kodecs-mp4.md) - coordinate `fmp4` shell error handling
- [kodecs-rtsp anti-misuse API](/quest/m2/anti-misuse-apis/kodecs-rtsp.md) - coordinate RTSP shell error handling
- [kixel-ai/snek#661](https://github.com/kixel-ai/snek/issues/661) - future `arena`/`bump` page pool for `kodecs-srt/src/ring.rt`
