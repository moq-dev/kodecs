# [M] Replace kodecs-srt receive VecDeque with an O(1) ring and fuse TX encryption

## Goal

Eliminate `ReceiveBuffer`'s O(N) `VecDeque::insert` memmove on out-of-order and
recovered packets and eliminate per-packet shared-`Bytes` heap allocations and
triple payload copies on encrypted send/receive so loss recovery stays O(1) at
4k–8k BDP windows and encrypted SRT overhead drops to the hardware AES-CTR cost
alone—with zero public API or wire changes.

Non-goals: initial send pacing ([#448](https://github.com/moq-dev/kodecs/issues/448)),
vanished-peer retransmit throttling ([#435](https://github.com/moq-dev/kodecs/issues/435)),
or handshake clock handling ([#530](https://github.com/moq-dev/kodecs/issues/530)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Replace the sorted `VecDeque` receive buffer with a two-level paged
  sequence-indexed ring (allocating pages lazily on arrival so memory stays
  bounded to arrived packets, decided 2026-12-25, afk, `/quest-afk`) and fuse TX
  serialization + AES-CTR encryption directly into the transmit buffer without
  changing `kodecs-srt`'s public API (rejected: keeping `apply_in_place`'s
  `try_into_mut()` copy-on-share model; a single flat ring that eagerly allocates
  the full flow window on a far-ahead sequence number).

Decided 2026-12-25 (maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Move from `m1` to `m2` and block behind
  [kodecs-srt's native Rattle port](/quest/m2/rattle-port/kodecs-srt.md) so the
  paged O(1) receive ring and fused TX encryption land directly on the Rattle
  protocol core and its thin Rust crypto shell rather than being written twice.

Measured baseline on Neoverse-V3 (`swole bench -p kodecs-srt --bench connection`,
240 × 1,316 B):

- `srt_send[aes_128/8/loss_0]`: **149.9 µs** vs `plain/8/loss_0` **81.21 µs** (**1.85×**, +286 ns/pkt despite ARMv8 hardware `aese`/`aesmc`).
- `srt_receive[aes_128/8/loss_0]`: **132.8 µs** vs `plain/8/loss_0` **72.35 µs** (**1.84×**, **70.39 minor faults/call** vs 50.78 plain).

Root causes:

1. `kodecs-srt/src/protocol/receiver/buffer.rs:412-422`: `ReceiveBuffer::recover_data`
   binary-searches `VecDeque<DataPacket>` and calls `self.received.insert(index, data)`,
   shifting up to 8,192 `DataPacket`s (~450 KB memmove) on every out-of-order or
   recovered packet. `message_packet_count_at` (`:431-445`) scans linearly.
2. `kodecs-srt/src/protocol/encryption/mod.rs:76-82`: `apply_in_place` calls
   `Bytes::try_into_mut()`, which fails whenever payload `Bytes` are shared
   (1-to-N live fanout, `SendBuffer` retention for retransmit, or coalesced GRO
   slices), allocating and copying a fresh `BytesMut` per packet (`StreamKey`
   in `encryption/key.rs:168-193` already caches the expanded AES cipher, so
   the measured +286 ns/packet and 70.39 minor faults/call come from this
   per-packet copy/allocation plus the AES-CTR pass itself).
3. TX copies each packet 3×: `SendBuffer::send_packet` (`sender/buffer.rs:429`)
   clones `DataPacket` into `Output`'s queue → `apply_in_place` alloc+copy →
   `packet.serialize(buf)` copy into `poll_transmit`'s buffer (`connection/mod.rs:345`).

Work (building on the graduated Rattle `kodecs-srt` crate — paged O(1) receive
ring in proven `.rt` `ReceiveBuffer` and fused serialization + AES-CTR
encryption across the thin Rust crypto/transmit shell):

- Replace `ReceiveBuffer.received` with a **two-level paged sequence-indexed
  ring** (fixed-size lazily allocated pages of e.g. 64 `Option<DataPacket>`
  slots indexed by `(seq - head) / PAGE_SIZE`, starting with 0 allocated pages
  and freeing pages as `head` advances past them), giving O(1) insert, duplicate
  check, recovery, and contiguous range delivery without allocating the full
  flow window on a single far-ahead packet. Update `memory_follows_what_arrived`
  (`kodecs-srt/src/protocol/receiver/buffer/test.rs:906-927`) to assert `0`
  allocated packet slots at construction and `<= 1` allocated page (e.g. `<= 64`
  packet slots, not the 8,192-slot flow window) after pushing one packet at
  `seq = 8000`. Add a loss/reordering benchmark at 4k–8k window depth to
  `benches/connection.rs` to measure O(N) → O(1) directly.
- Fuse SRT header serialization + AES-CTR XOR (using `StreamKey`'s already-cached
  expanded cipher) directly into `poll_transmit`'s `buf: &mut Vec<u8>` reading
  from immutable shared `Bytes` in `SendBuffer` (or encrypt once on first send
  into a reusable TX slab and reference it from `Output` without cloning
  `DataPacket`), eliminating shared-`Bytes` allocs and redundant TX copies.
- On RX, copy/decrypt incoming datagrams in a single pass into a pooled receive
  slab (avoiding `Bytes::try_into_mut()` fallback copies and minor page faults).
- Verify with `snek` proofs, `just ci`, existing `klaw` SRT state-machine
  models, fuzz targets, and before/after `swole bench -p kodecs-srt --bench connection`.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Demand-driven kodecs-srt sender with bounded bursts and vanished-peer check](/quest/m1/kodecs-srt-sender-redesign.md) - rewrites `Connection::poll_transmit`, `SendBuffer::send_packet`, and `Output` first so fused TX encryption builds directly on control-only `Output` (decided 2026-12-25, afk, `/quest-afk`)
- [Port kodecs-srt wire framing, ARQ, TSBPD, and connection state machines to native Rattle](/quest/m2/rattle-port/kodecs-srt.md) - ports `kodecs-srt`'s `ReceiveBuffer` and `poll_transmit` core to native Rattle first so the paged O(1) ring and fused TX encryption land directly on the Rattle implementation

## Related

- [moq-dev/moq#13014](https://github.com/moq-dev/moq/issues/13014) - steady-state SRT playback CPU regression in `moq-srt`
- [#435](https://github.com/moq-dev/kodecs/issues/435) - separate vanished-peer retransmit rate fix
- [#448](https://github.com/moq-dev/kodecs/issues/448) - separate initial send pacing fix
