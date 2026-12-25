# [S] Bound kodecs-rtmp per-read reply amplification and fix connect description overflow

## Goal

Bound peer-triggered protocol-reply amplification in `kodecs-rtmp` without penalizing caller-queued media, and fix `connect`'s `_result` status description so valid 65,505–65,535-byte AMF0 `app` names do not fail serialization with `Amf0SerializationError::NormalStringTooLong` — non-breaking and preserving `Io::wants_read()` semantics and `moq-rtmp` compatibility.

Non-goals: breaking `kodecs-rtmp`'s public API, adding new `Error` variants (tracked separately in [Expose structured error causes in kodecs-mpegts and kodecs-rtmp](/quest/m2/ingest-error-taxonomy.md)), adding a redundant `Io::greeting` cap (verified `Io::read` enforces `Error::Unpolled` and `poll_handshake` consumes `greeting` whole each turn, so `greeting` never accumulates across caller reads), or changing chunk serialization throughput ([Optimize kodecs-rtmp throughput](/quest/m2/kodecs-rtmp-throughput.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` audit):

- ✅ Track protocol-reply bytes queued since the last drain in a dedicated counter (separate from `self.replies = self.outgoing.len()`, which includes queued media) and fail the connection when peer-triggered reply amplification exceeds 256 KiB, and replace `connect`'s echoed `connect.app` status string with `"Connection succeeded."` (rejected: checking `self.replies` directly, which disconnects legitimate slow players with a >256 KiB queued keyframe when a PingRequest/ACK arrives; returning `Ok(None)` early mid-buffer with `unpolled = true`, which violates `Driver::exchange` and `moq-rtmp`'s `Wire` contract; adding a dead `Io::greeting` cap).

Root causes:

1. `kodecs-rtmp/src/server/session.rs:93-97,232-246,340` & `kodecs-rtmp/src/io.rs:230-251`: `Session::advance` drains every message in the last caller read in a single `poll`. A hostile peer can pack repeated ~20-byte malformed `createStream`/`publish`/`play` commands into a single read, amplifying each command into a ~110-byte `_error` reply (~5.5× amplification per caller read — e.g. ~350 KiB from a 64 KiB read, or ~350 MB if a caller feeds up to `ChunkDeserializer`'s 64 MiB `InputLimit`) into unbounded `Io::outgoing` before the caller can write or drop the peer.
2. `kodecs-rtmp/src/server/session.rs:216`: `format!("Successfully connected on app: {}", connect.app)` produces a >65,535-byte string whenever a valid client sends a 65,505–65,535-byte AMF0 `app` name, failing `_result` serialization with `Error::Amf0(Amf0SerializationError::NormalStringTooLong)` and echoing up to 64 KB of peer input back on the wire.

Implementation:

1. **Bound peer-triggered reply bytes independently of queued media** (`kodecs-rtmp/src/io.rs:22-30,119-123,138-145,220-251`):
   - Add a dedicated counter on `Io` (e.g., `pending_reply_bytes: usize`) that tracks **only** bytes appended by protocol replies (`Io::queue` / `Io::queue_reply`), NOT caller media queued via `Io::send`. (In shipped code, `Io::queue` sets `self.replies = self.outgoing.len()`, so checking `self.replies` would count queued media behind a reply and falsely disconnect a slow viewer whose 400 KB keyframe is followed by a 20-byte `PingResponse` or ACK, as exercised by `queued_media_does_not_stop_reading` in `kodecs-rtmp/src/server/test.rs`.)
   - Reset `pending_reply_bytes` to `0` once `Io::sent` drains `self.replies` to `0` (all previously queued replies have been written), or track exact remaining reply bytes cleanly without counting media bytes.
   - Before appending a reply in `Io::queue_reply`, check `self.pending_reply_bytes.saturating_add(packet.len()) > MAX_REPLY_BYTES` (`256 * 1024`, grounded in RTMP's ~150 B handshake/setup bursts and <1 KB command/control replies). On overflow, fail the connection cleanly with `Error::Malformed` (ending `Io` per `poll_*`'s final-error contract) instead of amplifying a hostile command flood.
   - Extend `Io::assert_bounded` (`io.rs:138-145`) to assert `self.pending_reply_bytes <= MAX_REPLY_BYTES` so existing property tests and the `session` fuzz target enforce the bound automatically.
2. **Use a fixed `connect` success description** (`kodecs-rtmp/src/server/session.rs:216`):
   - Replace `format!("Successfully connected on app: {}", connect.app)` with `"Connection succeeded."` (verified no tests in `kodecs-rtmp` or `moq-rtmp` match on `"Successfully connected on app:"`), eliminating both the `NormalStringTooLong` failure on valid 65,505–65,535-byte `app` names and 64 KB peer reflection.
3. **Verification**:
   - Add unit tests for: a burst of malformed `createStream`/`publish`/`play` commands failing once `pending_reply_bytes` hits `MAX_REPLY_BYTES` without unbounded growth; a legitimate player with >256 KiB of queued media in `outgoing()` still handling `PingRequest` / ACK replies without disconnecting (extending `queued_media_does_not_stop_reading`); and a 65,535-byte `connect.app` succeeding without `NormalStringTooLong`.
   - Run `nix develop --command just ci` and `nix develop --command just interop`.

## Related

- [Expose structured error causes in kodecs-mpegts and kodecs-rtmp](/quest/m2/ingest-error-taxonomy.md) - promotes peer limit breaches out of opaque `Error::Malformed` into a typed `Error::Limit` variant
- [Optimize kodecs-rtmp throughput](/quest/m2/kodecs-rtmp-throughput.md) - complementary RTMP chunk deserializer and vectored TX throughput quest
- [Drop legacy FP9 RTMP handshake](/quest/m2/kodecs-rtmp-drop-fp9-handshake.md) - complementary handshake simplification
