# [S] Prune redundant kodecs-rtmp unit tests and kodecs-pipewire setter doctests

## Goal

Remove ~11 legacy `kodecs-rtmp` unit tests (~240 LoC) already subsumed by its `proptest` and `klaw` suites and trim 28 redundant copy-pasted callback-setter doctests (~300 doc LoC) inherited from `pipewire-rs` in `kodecs-pipewire` — while preserving every `proptest`, `klaw` history model, DoS/reservation check, `kodecs-pipewire` builder overview example, all 9 `compile_fail` safety doctests, and all 60 live-daemon/Miri `#[test]` functions.

Non-goals: weakening `kodecs-rtmp` `fuzz`/`interop`/`klaw`/`proptest` coverage or removing any `kodecs-pipewire` `compile_fail` contract or `#[test]` function.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` test-pruning audit):

- ✅ Delete the 28 inherited `pipewire-rs` per-setter `# fn example(...)` doctests while keeping every builder overview example and all 9 `compile_fail` safety doctests (rejected: keeping all 56 `kodecs-pipewire` doctests).
- ✅ Breaking API changes to `moq-dev/moq` are allowed where they simplify the crates.

Implementation:

1. **`kodecs-rtmp` (~11 tests, ~240 LoC)**:
   - `kodecs-rtmp/src/handshake/mod.rs` (lines 659–702): delete `can_handshake_with_itself` (duplicates `handshake/test.rs:21-27` `seeded_handshakes_replay_their_packets`) and `sends_outbound_p0_p1_if_p0_received_and_outbound_p0_and_p1_not_yet_sent`. **Keep** `bad_version_if_first_byte_is_not_a_3`, `can_accept_jw_player_example_p0_and_p1`, and `can_handshake_with_client_sending_original_rtmp_specification_handshake`.
   - `kodecs-rtmp/src/chunk_io/deserializer/test.rs` (lines 30–64 and 347–457): consolidate or delete the 6 basic chunk-parsing/interleaving tests (`interleaved_shorter_message_does_not_underflow`, `interleaved_longer_message_does_not_mix_payloads`, `can_read_type_0_chunk_for_every_csid_and_timestamp_width`, `compressed_headers_accumulate_deltas`, `type_2_chunk_that_exceeds_max_chunk_size_does_not_keep_applying_delta_to_timestamp`, `can_read_type_3_chunk_that_follows_type_0_has_extended_timestamp`) into a single targeted table/edge test where not already covered by `chunk_io/test.rs:190-202` (`serialized_messages_survive_interleaving_and_splits`, `proptest`) and `interleaved_compressed_headers_and_fragmented_input_match_independent_streams` (lines 74–128). **Keep** all memory-reservation, limit, and abort tests (lines 146–331).
   - `kodecs-rtmp/src/chunk_io/test.rs` (lines 7–25): delete `can_deserialize_messages_serialized_by_chunk_serializer_struct` (subsumed by the `proptest` directly below it).
   - `kodecs-rtmp/src/messages/message_payload.rs` (lines 331–366): delete the 2 legacy `can_get_rtmp_message_for_amf0_*_flagged_as_amf3` tests where already covered by `messages/message_payload/test.rs:13-29` (`only_amf3_commands_strip_their_leading_zero`) and `messages_round_trip_through_their_type_ids`.
   - **Keep** all protected `"good tests"`: `client::test::{any_split_reaches_our_server, the_client_sends_each_command_in_turn}`, `chunk_io::serializer::test::header_format_follows_the_previous_chunk`, `client/test/history*.rs`, `server/test/history.rs`, `fuzz::test::*`, and `tests/interop.rs`.
2. **`kodecs-pipewire` (28 redundant per-setter doctests, ~300 doc LoC)**:
   - Remove the copy-pasted single-setter `# Examples` blocks (`# fn example(...) { ... }` never executed, only type-checking one `.setter(...).register()` call) on individual listener-builder methods in:
     - `kodecs-pipewire/src/stream/mod.rs` (lines 883–1092: 8 per-setter doctests duplicating the builder example at line 820)
     - `kodecs-pipewire/src/proxy.rs` (lines 215–322: 5 per-setter doctests repeating the 5-callback builder example at line 192)
     - `kodecs-pipewire/src/core/mod.rs` (lines 129–195: 3), `client.rs` (lines 239–274: 2), `metadata.rs` (lines 118–154: 2), `node.rs` (lines 304–344: 2), `registry/mod.rs` (lines 130–162: 2), `link.rs` (lines 203–210: 1), plus 3 duplicate `no_run` setter snippets.
   - **Keep** 1 overview example per builder struct, **all 9 `compile_fail` safety-contract doctests** (`buffer.rs`, `loop_/mod.rs`, `properties/box_.rs`, `spa/pod/frame.rs`, `stream/mod.rs`), and all 60 `#[test]` functions.
3. Verify with `nix develop --command just ci` (including `cargo test --doc`) and report before/after test/doctest counts, LoC, and `cargo test --doc` wall time in PR `## Validation`.
