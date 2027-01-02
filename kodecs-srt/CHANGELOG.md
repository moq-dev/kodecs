# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.6](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.8.5...kodecs-srt-v0.8.6) - 2027-01-02

### Fixed

- harden AEC reset, MP4 indexing, RTSP authorization and SRT listener checks ([#1015](https://github.com/moq-dev/kodecs/pull/1015))
- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(swole)* bump workspace to v0.6.1 and validate Nightly bench reports ([#1024](https://github.com/moq-dev/kodecs/pull/1024))

## [0.8.5](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.8.4...kodecs-srt-v0.8.5) - 2027-01-01

### Added

- *(kodecs-srt)* bound a listener's callers across addresses, redact stream IDs, and fuzz ACLs and key refreshes ([#972](https://github.com/moq-dev/kodecs/pull/972))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Shrink kodecs-srt's Rust shell into its Rattle core ([#873](https://github.com/moq-dev/kodecs/pull/873))
- Fix SRT interop hang when a refusal beats srt-live-transmit's epoll registration ([#856](https://github.com/moq-dev/kodecs/pull/856))
- Scope Rattle proof rules and prove codec table and cursor bounds ([#824](https://github.com/moq-dev/kodecs/pull/824))

## [0.8.4](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.8.3...kodecs-srt-v0.8.4) - 2026-12-29

### Other

- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))

## [0.8.3](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.8.2...kodecs-srt-v0.8.3) - 2026-12-28

### Other

- Port kodecs-srt's ARQ, TSBPD and connection engine to Rattle ([#747](https://github.com/moq-dev/kodecs/pull/747))

## [0.8.2](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.8.1...kodecs-srt-v0.8.2) - 2026-12-28

### Other

- Port kodecs-srt wire framing and HSv5 handshake ([#689](https://github.com/moq-dev/kodecs/pull/689))
- upgrade klaw dev-dependency to 0.8 ([#726](https://github.com/moq-dev/kodecs/pull/726))
- Replace kodecs-srt receive VecDeque with an O(1) ring and fuse TX encryption ([#714](https://github.com/moq-dev/kodecs/pull/714))

## [0.8.1](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.8.0...kodecs-srt-v0.8.1) - 2026-12-27

### Other

- Fix SRT caller keepalive fuzz crash, repair budget deferral, and receiver fragment cleanup ([#704](https://github.com/moq-dev/kodecs/pull/704))

## [0.8.0](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.7.0...kodecs-srt-v0.8.0) - 2026-12-27

### Added

- [**breaking**] harden public enum coverage and SRT seed API ([#664](https://github.com/moq-dev/kodecs/pull/664))

### Fixed

- *(kodecs-srt)* keep delivering messages after malformed fragments with late drop disabled ([#647](https://github.com/moq-dev/kodecs/pull/647))
- *(kodecs-srt)* pace bounded batches and defer repairs at transmit time ([#592](https://github.com/moq-dev/kodecs/pull/592))
- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Ship license files in kodecs-mpegts and exclude proptest-regressions in kodecs-srt ([#671](https://github.com/moq-dev/kodecs/pull/671))
- Adopt klaw 0.7 cover, ReplayCx::require, parallel, and quotient features across models ([#666](https://github.com/moq-dev/kodecs/pull/666))
- Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget ([#587](https://github.com/moq-dev/kodecs/pull/587))
- Remove replaceable dependencies and trim rand, sha1, and proptest in kodecs-srt and kodecs-rtmp ([#622](https://github.com/moq-dev/kodecs/pull/622))
- Migrate kodecs-pipewire, kodecs-rtmp, kodecs-srt, and kodecs-vaapi to klaw 0.7 ([#624](https://github.com/moq-dev/kodecs/pull/624))
- Drop tracing-attributes and remove thiserror from single-error crates ([#623](https://github.com/moq-dev/kodecs/pull/623))
- Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs ([#617](https://github.com/moq-dev/kodecs/pull/617))

## [0.7.0](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.6.4...kodecs-srt-v0.7.0) - 2026-12-24

### Fixed

- *(kodecs-srt)* set the peer's clock from its handshake alone ([#531](https://github.com/moq-dev/kodecs/pull/531))

### Other

- *(kodecs-srt)* [**breaking**] delete the old API ([#508](https://github.com/moq-dev/kodecs/pull/508))

## [0.6.4](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.6.3...kodecs-srt-v0.6.4) - 2026-12-23

### Added

- *(kodecs-srt)* a Listener that hands out connections ([#487](https://github.com/moq-dev/kodecs/pull/487))
- *(kodecs-srt)* one Connection from dial to close ([#473](https://github.com/moq-dev/kodecs/pull/473))

### Fixed

- *(kodecs-srt)* follow a drifting peer clock through jitter ([#461](https://github.com/moq-dev/kodecs/pull/461))
- *(kodecs-srt)* recover from loss without resending what arrived ([#454](https://github.com/moq-dev/kodecs/pull/454))

### Other

- *(deps)* move to swole 0.3.0 ([#495](https://github.com/moq-dev/kodecs/pull/495))

## [0.6.3](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.6.2...kodecs-srt-v0.6.3) - 2026-12-22

### Fixed

- *(kodecs-srt)* hold what arrived, and drain only what can still be delivered ([#446](https://github.com/moq-dev/kodecs/pull/446))

## [0.6.2](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.6.1...kodecs-srt-v0.6.2) - 2026-12-22

### Fixed

- *(kodecs-srt)* bound the refused callers a listener remembers ([#441](https://github.com/moq-dev/kodecs/pull/441))

## [0.6.1](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.6.0...kodecs-srt-v0.6.1) - 2026-12-22

### Fixed

- *(kodecs-srt)* expire callers from a deadline queue and answer only for losses a peer can miss ([#434](https://github.com/moq-dev/kodecs/pull/434))

### Other

- audit media invariants and extend Opus i16 and SRT repair fuzzing ([#416](https://github.com/moq-dev/kodecs/pull/416))

## [0.6.0](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.5.1...kodecs-srt-v0.6.0) - 2026-12-20

### Added

- *(kodecs-srt)* let a driver refuse retransmissions it has no budget for ([#355](https://github.com/moq-dev/kodecs/pull/355))
- *(kodecs-srt)* report the first cause of connection shutdown ([#384](https://github.com/moq-dev/kodecs/pull/384))

### Fixed

- *(kodecs-srt)* retry a lost early repair within the playout window ([#409](https://github.com/moq-dev/kodecs/pull/409))
- *(kodecs-srt)* let the peer play buffered media before shutdown ([#388](https://github.com/moq-dev/kodecs/pull/388))
- *(kodecs-srt)* [**breaking**] enforce the minimum AES key size on listeners ([#386](https://github.com/moq-dev/kodecs/pull/386))

### Other

- adapt RTMP, SRT and VA-API history models to Klaw 0.6 ([#406](https://github.com/moq-dev/kodecs/pull/406))

## [0.5.1](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.5.0...kodecs-srt-v0.5.1) - 2026-12-17

### Added

- *(kodecs-srt)* report smoothed RTT and retransmitted bytes ([#225](https://github.com/moq-dev/kodecs/pull/225))

## [0.5.0](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.4.1...kodecs-srt-v0.5.0) - 2026-12-14

### Added

- expand nightly fuzz targets across codecs, protocols, and FFI parsers ([#286](https://github.com/moq-dev/kodecs/pull/286))
- *(kodecs-srt)* [**breaking**] report why the listener rejected a caller ([#270](https://github.com/moq-dev/kodecs/pull/270))

### Fixed

- *(kodecs-srt)* key listener sessions by caller so a late conclusion can't orphan a newer one ([#323](https://github.com/moq-dev/kodecs/pull/323))
- *(kodecs-srt)* [**breaking**] stamp a retransmitted conclusion with the time it is resent ([#318](https://github.com/moq-dev/kodecs/pull/318))
- *(kodecs-srt)* recover 5% loss against libsrt and turn interop loss on ([#291](https://github.com/moq-dev/kodecs/pull/291))
- *(kodecs-srt)* [**breaking**] close listener DoS, schedule armed timers only, fix ACK/KM/clock bugs, and inject the RNG ([#251](https://github.com/moq-dev/kodecs/pull/251))

### Other

- Key the kodecs-srt fuzz listener driver's connections by session ([#336](https://github.com/moq-dev/kodecs/pull/336))
- Skip a partial message when a kodecs-srt receiver resynchronizes onto it ([#330](https://github.com/moq-dev/kodecs/pull/330))
- Remove six SRT errors the driver cannot receive ([#321](https://github.com/moq-dev/kodecs/pull/321))
- Check the full released payload in the SRT history model ([#324](https://github.com/moq-dev/kodecs/pull/324))
- Keep a kodecs-srt receiver open after the sender drops past its full buffer ([#319](https://github.com/moq-dev/kodecs/pull/319))
- *(kodecs-srt)* model-check listener handshakes and connections with klaw::history ([#309](https://github.com/moq-dev/kodecs/pull/309))
- Document the kodecs-srt public API ([#299](https://github.com/moq-dev/kodecs/pull/299))
- audit crate guides, downstream use and rustdoc coverage ([#289](https://github.com/moq-dev/kodecs/pull/289))
- *(kodecs-rtmp, kodecs-srt)* live FFmpeg/libsrt interop, stateful SRT simulation, RTMP benches ([#284](https://github.com/moq-dev/kodecs/pull/284))
- *(kodecs-srt)* model-check key rotation, shutdown, and ARQ with kla ([#278](https://github.com/moq-dev/kodecs/pull/278))

### Changed

- **Breaking:** `MultiplexListener::new` and `Connect::new` take an RNG
  (`&mut impl CryptoRng`), which seeds every socket id, starting sequence number, SYN
  cookie key, and encryption key, so a seeded driver replays a session exactly. See
  [MIGRATE.md](MIGRATE.md).
- **Breaking:** `OptionsError::{LocalPortRequiredToListen, MismatchedAddressFamilies,
  InvalidRemoteAddress, InvalidLocalAddress, InvalidStreamId}` and
  `PacketParseError::BadFilter` are gone: nothing returned them. See
  [MIGRATE.md](MIGRATE.md).
- **Breaking:** a sender buffer below 46592 bytes fails validation with
  `OptionsError::SendBufferMin`.
- **Breaking:** `listener::Action::RejectConnection` is
  `(SessionId, RejectReason, (Packet, SocketAddr))`: it carries why the caller was refused
  (such as `UNSECURE` or `BADSECRET`), and the refusal is no longer an `Option`. See
  [MIGRATE.md](MIGRATE.md).
- `DuplexConnection::next_timer` wakes only for a deadline that is armed: a NAK only while
  a packet is missing, a retransmission timeout, a shutdown or drain deadline, a keepalive,
  or a statistics report. A quiet connection no longer wakes every 20 ms, and polling at a
  deadline acts on it.
- A statistics report `check_timers` finds due waits for `should_update_statistics`.
- A NAK carries at most a segment's payload of losses, and only those it carries back off.
- A listener gives each caller at an address its own session, as libsrt does, so a late
  conclusion from a caller that restarted can't displace a newer caller's session, and a
  driver may hold two connections for one address. An address holds at most two callers,
  live or ended, so a third caller from it is refused until a session idles out and its
  caller's cookie expires (at most two minutes after it was minted). Cookies are HMAC-SHA1
  under a random key.
- A key refresh that would put back a replaced key is acknowledged but changes nothing.
  A replaced key is zeroized at rotation, leaving only its SHA-1 digest for that check.
  Keys, key-encrypting keys, and passphrases are zeroized on drop.
- Retransmission timeouts are capped at the peer idle timeout, and the initial RTT at
  100 ms.
- An ACK with a negative RTT is refused with `PacketParseError::NegativeRtt`.

### Added

- `MultiplexListener::next_timer`, when the listener next needs `Input::Timer`.
- `DataPacket`, `PacketLocation`, `MediaDirection`, and `PacketCount` implement `Hash`.

### Fixed

- The caller's conclusion and the listener's response carry this side's own timestamp
  instead of echoing the peer's, so libsrt anchors its playout at the right time rather than
  treating every packet as already late and dropping each loss before its retransmission.
  The listener stamps its response when access control answers, so a slow verdict doesn't
  delay libsrt's playout.
- **Breaking:** `Connect<ConclusionWait>::retransmit` takes `now` and stamps the
  retransmitted conclusion with the time since the first, so a lost first conclusion no
  longer delays libsrt's playout by the retransmission's lateness. See
  [MIGRATE.md](MIGRATE.md).
- A retransmission timeout follows the RTT measured since the packet was sent, not the
  handshake's 100 ms guess, so a packet whose NAK was lost is resent within the latency. A
  higher RTT reported after sending, such as libsrt's unmeasured guess, never postpones it.
- The receiver's first RTT sample replaces the handshake's guess, as libsrt's does, so a
  lost retransmission is NAKed again within the latency.
- A connection closes once the application took the media, without waiting for an ACK2
  the peer stops sending after a SHUTDOWN.
- A late packet drops on time behind a full flow window.
- Time, timer, rate, and sequence-number arithmetic saturates instead of overflowing or
  dividing by zero on a peer's values.

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.4.0...kodecs-srt-v0.4.1) - 2026-12-13

### Other

- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.3.0...kodecs-srt-v0.4.0) - 2026-12-07

### Other

- [**breaking**] move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

### Changed

- **Breaking:** `caller::Connect` is `Connect<S>`, moving from `Configured` through
  `InductionWait` to `ConclusionWait`. `start` sends the induction, `retransmit` replaces
  `handle_tick`, and `handle_packet` consumes the handshake and returns `InductionStep` or
  `ConclusionStep` in place of `ConnectionResult`. See [MIGRATE.md](MIGRATE.md).

### Removed

- **Breaking:** `caller::ConnectionResult` and `ConnectError::{ExpectedHsReq,
  ExpectedNoExtFlags, ExpectedAccessControlResponse}`.

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.2.2...kodecs-srt-v0.3.0) - 2026-12-07

### Other

- *(kodecs-srt)* [**breaking**] ship 0.3 without always-zero stats and unread options ([#183](https://github.com/moq-dev/kodecs/pull/183))

### Changed

- **Breaking:** `caller::Connect::handle_tick` takes no arguments.

### Removed

- **Breaking:** options the crate never read: `options::Connect` and `SocketOptions::connect`,
  with `OptionsError::{InvalidIpTtl, UdpReceiveBufferTooLarge, UdpSenderBufferTooLarge}`,
  `options::Receiver::{reorder_tolerance_max, drift_tracer}`, and
  `options::Sender::intensive_retransmission`. UDP buffers larger than the flow window no
  longer fail validation. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** statistics that were always zero: 17 `SocketStatistics` fields and
  `ListenerStatistics::{rx_bytes, tx_bytes, delegated_bytes, cx_accepted}`. See
  [MIGRATE.md](MIGRATE.md) for the list.

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.2.1...kodecs-srt-v0.2.2) - 2026-12-05

### Other

- Cut dead handshake paths, write-only fields, and slow redundant tests from kodecs-srt ([#156](https://github.com/moq-dev/kodecs/pull/156))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-srt-v0.2.0...kodecs-srt-v0.2.1) - 2026-12-05

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/3989c2e78dca80298b5e1df195196b6b8320c5f9...kodecs-srt-v0.2.0) - 2026-12-03

### Added

- *(srt)* fuzz the parser, connection, and listener
- *(kodecs-srt)* [**breaking**] trim the public API to what a driver uses, with libsrt's sender buffer

### Other

- *(srt)* check the listener forgets expired callers, and note what may not replay
- *(kodecs-srt)* finish the fork notes and migration guide, tidy review notes
- *(kodecs-srt)* [**breaking**] log through tracing with structured fields
- *(kodecs-srt)* format
- *(kodecs-srt)* [**breaking**] make protocol internals private

### Changed

- The public API is what a driver names: the listener, caller, and connection state
  machines, their options, settings and statistics, the packet a driver parses and
  serializes, and the stream id access-control syntax. The `protocol` module and the
  packet, settings, and options internals are private; see [MIGRATE.md](MIGRATE.md).
- The caller's handshake moves to `caller`, and `Connect::new` picks its starting
  sequence number at random.
- The sender buffer defaults to libsrt's 8192 packets instead of 32, which held a sender
  behind one large keyframe.
- A peer's malformed or unsolicited datagrams are logged at debug rather than warn, and
  counted in `SocketStatistics::rx_parse_errors` and `rx_unsolicited`.
- Logs go through `tracing` instead of `log`. Connection and listener packet events
  carry the socket id or local address, the peer address, and the reason as fields.

### Fixed

- A connection that hit its close timeout no longer takes a late copy of a packet it
  already acknowledged as new and delivers it again.
- A full ACK no longer claims a byte receive rate the wire drops, which it carries only
  after a link capacity.
- A rejection no longer echoes the unsupported feature it refuses, which it never sent.

### Removed

- `SocketOptions::new` and the `Valid` options builder; build `SocketOptions` as a struct
  and validate it with `ConnInitSettings::try_from`.

## [0.1.0]

First release: the live-mode parts of srt-protocol 0.4.4 that moq-dev/moq's `moq-srt`
uses, hardened for untrusted input. Drivers supply `Instant::from_elapsed(duration)` from one monotonic origin.

### Removed

- Rendezvous, file-mode congestion control, packet filters, socket groups, and the URI,
  bind, caller, and listener option builders. A peer asking for any of them is refused
  with libsrt's reject reason.
- The `drop_delay`, `nak_report`, and `min_version` options, which nothing read.

### Fixed

- Malformed packets, unknown extensions, and post-handshake SRT control packets no
  longer panic.
- Key material a listener can't use is refused with libsrt's reason instead of
  panicking: keys sent to a listener without a passphrase, a response in place of a
  request, or a key size other than the listener's own, which it now takes as libsrt
  does.
- Key refreshes reuse the connection's passphrase key rather than deriving it again.
- An unknown handshake extension is skipped, and a zero command or an overrunning block
  ends them, as libsrt does, rather than dropping the handshake.
- A NAK naming a huge range costs no more than the send buffer, and one spanning half
  the sequence space no longer puts unsent packets in the loss list.
- A backwards drop request no longer panics, and drop requests and too-late drops work
  across the sequence-number wrap.
- A peer's maximum packet size below 76 bytes is refused instead of looping forever.
- The listener answers inductions with keyed, stateless SYN cookies and expires sessions
  that go silent, so unanswered handshakes hold no state.
- Every access control answer ends its handshake: a conclusion without a handshake
  request is refused as rogue rather than left pending, and a verdict arriving after its
  address's session reopened no longer panics.
- The receive buffer is one window, as in libsrt 1.5.6. A forward packet past it is
  refused while buffered media drains, and closes an empty window when late drop is on.
- A data packet larger than the negotiated MSS allows is refused before it is buffered.
- A listener's handshake response advertises the latency both sides settle on, and times
  the connection from the conclusion's arrival rather than access control's answer.
- An empty stream id sends no SID extension.
- Each listener session has its own socket id, so the listener's, which any induction
  reveals, reaches no connection. A caller restarting from the same address replaces its
  old session, and an ended session's conclusion can't reopen it while its cookie lasts.
- On the peer idle timeout, or after a SHUTDOWN, a connection keeps releasing media it
  already received, for up to twice the receive latency, instead of closing at once.
- A sender keeps its last packet until it is acknowledged or the drain deadline passes,
  resending it once when the data stream closes, and doesn't wake its pacing timer behind
  a full flow window, which follows the receive space the peer's ACKs advertise.
- Each slot rejects the key its latest refresh replaced. Older refreshes can still be accepted.
- Loss and sender drop statistics count packets and bytes, not NAK ranges, and an ACK2
  measures its RTT once.
- Debug logs show media's time and length, not its bytes.
- Latencies above the handshake's 65,535 ms and a zero peer idle timeout are refused.

### Changed

- `Connect::new` takes a `StreamId`, so a stream id over 512 bytes can't be sent.
- `DuplexConnection::next_timer` takes whether the driver has room for released data, so
  a driver waiting for that room isn't woken by the message it can't take yet.
- `ConnInitSettings` is built with `TryFrom<SocketOptions>`, which validates the options.
- A listener's `SessionId` carries a generation, so a late answer for an earlier handshake
  from the same address is ignored.
- An encrypted connection carries media one way, chosen by `KeySettings::direction`;
  plaintext connections stay duplex. Packets are encrypted on their first send and
  retransmitted as that ciphertext, and the connection closes before a key could repeat a
  packet sequence number.
- Local too-late drop is advertised on its own setting, and the sender drops late packets
  only when the peer receives with too-late drop.
- The peer idle timeout governs both the listener's route and the connection.
