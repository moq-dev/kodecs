# [S] Prune legacy srt-rs receiver, control, pending-connection, and listener tests

## Goal

Delete ~48 legacy `srt-rs` unit tests (~1,280 LoC) across `kodecs-srt`'s receiver buffer, receiver ARQ, control packets, pending listener handshake, listener lifecycle, and option helpers that are subsumed by Kixel's `klaw` history models and `proptest` suites, and drop the dead `ConnectError` payload kept alive solely for those private handshake tests — while preserving every empirically proven `"good test"`, `klaw` model, `proptest`, Wireshark vector, forged-handshake check, and interop test.

Non-goals: touching `protocol/sender/buffer/test.rs` or `connection/engine/test.rs` (handled in [kodecs-srt-sender-redesign](/quest/m1/kodecs-srt-sender-redesign.md) to avoid merge conflicts), or weakening `tests::session`, `listener::model`, `connection::model`, `tests::hostile`, `tests::stateful`, `tests::connect`, `tests::lossy_deterministic`, `tests::timestamp_rollover`, or `tests/interop.rs`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` test-pruning audit):

- ✅ Split `kodecs-srt` test pruning cleanly without blocking: prune receiver, control, pending-connection, listener, modular-num, and option tests here in parallel, while [kodecs-srt-sender-redesign](/quest/m1/kodecs-srt-sender-redesign.md) deletes the ~16 legacy `sender/buffer/test.rs` and `connection/engine/test.rs` tests alongside its `refuse_retransmission` cleanup (rejected: blocking all `kodecs-srt` test pruning on `kodecs-srt-sender-redesign`; pruning sender/engine tests concurrently with merge conflicts).
- ✅ API changes that break `moq-dev/moq` are allowed where they simplify the crate or remove test-only seams.

Implementation (delete/consolidate only the listed legacy tests; preserve every protected `"good test"`):

1. **`kodecs-srt/src/protocol/receiver/buffer/test.rs`** (delete 11 legacy tests, ~590 LoC):
   - Delete lines 42–487 (`not_ready_empty`, `multi_packet_message_lost_last_packet`, `multi_packet_message_incomplete_transmission`, `single_packet_message_ready`, `push_packet_multi_packet_message_ready`, `prepare_loss_list`, `drop_too_late_packets`, `not_dropping_too_late_packets`, `drop_message`) and lines 554–694 (`drop_packets_across_the_wrap`, `buffer_sizing`) — subsumed by `runs_match_one_slot_per_packet` (`proptest`, line 1000) + `tests::session` + `tests::stateful`.
   - **Keep**: `clear_refuses_what_it_held`, `playout_latency_for_media_sent_before_origin`, `late_drop_preserves_complete_message_after_gap`, `explicit_drop_releases_the_next_message_without_late_drop`, `rx_acknowledged_time`, `a_nak_carries_whole_runs_within_its_capacity`, `an_empty_buffer_resynchronizes_past_its_capacity`, `resync_skips_partial_message_without_delaying_the_next`, `memory_follows_what_arrived`, `finishing_keeps_only_deliverable_messages`, `runs_match_one_slot_per_packet`, and `media_after_a_long_silence_is_on_time`.
2. **`kodecs-srt/src/protocol/receiver/arq/test.rs`** (delete 5 legacy wrapper tests, 270 LoC):
   - Delete lines 22–291 (`handle_data_packet_with_loss`, `ack_event`, `ack2_packet`, `is_drained`, `nak_event`) — subsumed by `connection::engine::model::link` + `tests::session`.
   - **Keep**: `arrival_speed` and `link_capacity_estimate` (lines 293–377).
3. **`kodecs-srt/src/packet/control/test.rs`** (net -10 tests, ~130 LoC):
   - Delete lines 369–374 (`raw_handshake_crypto_pt2`, which only calls `dbg!(&_packet)` without assertions).
   - Consolidate lines 20–174 (the 10 verbose `*_ser_des_test` functions, ~155 LoC) into 1 compact table-driven round-trip test (~30 LoC) covering every `ControlTypes` variant including `HandshakeResponse` (or extend `parsed_packets_round_trip` to generate valid structured handshakes and `ControlTypes` variants, since `parsed_packets_round_trip` currently parses arbitrary random bytes and skips `Err` parses).
   - **Keep**: `short_ack` (lines 376–382, real `libsrt` packet that previously crashed the parser), `test_reject_reason_deser_ser` (lines 384–390, exercises `<i32 as TryInto<RejectReason>>`), Wireshark hex vectors (`raw_srt_packet_test`, `raw_handshake_{ipv6,srt,sid,crypto}`), `test_unordered_hs_extensions`, `unknown_extensions_are_skipped_as_libsrt_does`, and `parsed_packets_round_trip`.
4. **`kodecs-srt/src/protocol/pending_connection/listen/test.rs`** & **`listen.rs`** (delete 6 tests, ~85 LoC + dead-code cleanup):
   - Delete lines 112–123 (`correct`), lines 158–222 (`send_data_packet`, `send_ack2`, `send_rendezvous`, `send_v4_conclusion`), and lines 233–238 (`reject`).
   - Change `ListenPacketOutcome::NotHandled(ConnectError)` in `protocol/pending_connection/listen.rs:51` to unit `ListenPacketOutcome::NotHandled` (removing the `#[cfg_attr(not(test), expect(dead_code, ...))]` suppression flagged by [audit-code](/quest/m2/audit-code.md)) and remove any `ConnectError` variants that become unused.
   - **Keep**: `response_carries_the_listeners_clock`, `send_no_ext_hs_conclusion` (lines 224–231, omits HSREQ from a V5 conclusion), `refuses_before_access_control`, `refuses_mismatched_key_material` (lines 299–330, forged KMRSP in place of KMREQ), `enforces_the_listener_minimum` (lines 332–351, forged header/key-material size mismatch), `accepts_the_callers_key_size` (lines 353–367, sole listener handshake test for `KeySize::Unspecified`), and `refuses_a_tiny_packet_size`.
5. **`kodecs-srt/src/listener/test.rs`** (delete 8 basic lifecycle tests, ~130 LoC):
   - Delete lines 99–148 (`a_waiting_caller_is_handed_out_once_until_it_expires`, `an_answer_outlives_the_caller_it_was_for`, `an_ignored_caller_asks_again`), lines 588–608 (`connect`, `reject`), lines 797–825 (`a_duplicate_induction_does_not_replace_the_session`, `an_expired_session_is_not_reopened_by_its_conclusion`), and lines 888–905 (`poll_timeout_wakes_for_each_expiry`) — subsumed by `listener::model::handshakes` (`klaw`, >30k histories) and `wakes_expire_whom_a_full_scan_would` (`proptest`).
   - **Keep** all protected `"good tests"` and edge tests (`wakes_expire_whom_a_full_scan_would`, `work_does_not_grow_with_remembered_callers`, `refusals_are_forgotten_oldest_first`, `a_restarted_caller_can_connect_before_the_previous_route_expires`, `a_connection_aborted_at_once_refuses_its_caller`, `encryption_that_does_not_match_refuses_the_caller`, etc.).
6. **Small consolidations**:
   - Fold `kodecs-srt/src/tests/not_enough_latency.rs` (33 LoC) into `tests/stateful.rs::drops_under_tight_latency_are_counted` (verify distinct coverage is retained; keep `lossy_deterministic.rs` and `timestamp_rollover.rs`).
   - Collapse `kodecs-srt/src/packet/modular_num.rs:166-213`'s 6 tiny tests into 1 focused wrap/ordering test.
   - Delete `kodecs-srt/src/options/srt_version/test.rs` (6 LoC) and `kodecs-srt/src/options/encryption/test.rs:11-19` (`try_from`; **keep** `formatting` at lines 3–9 guarding passphrase redaction).
7. Verify with `nix develop --command just ci` and report before/after test count, LoC, and `kodecs-srt` test timing in PR `## Validation`.

## Related

- [Demand-driven kodecs-srt sender with bounded bursts and vanished-peer check](/quest/m1/kodecs-srt-sender-redesign.md) - owns the ~16 legacy `sender/buffer/test.rs` and `connection/engine/test.rs` test deletions
- [Audit the code](/quest/m2/audit-code.md) - noted `NotHandled`'s test-only `dead_code` suppression
