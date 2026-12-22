# [M] SRT recovers from loss without resending what arrived

## Goal

Under steady packet loss, `kodecs-srt`'s sender resends about as many packets as
were lost, and its receiver asks for a missing packet once per round trip until
it arrives or is too late to play. Tests bound both the retransmitted share and
the packets that go undelivered.

## Plan

Two faults, each measured 2026-12-21 in the crate's own simulator
(`src/tests/stateful.rs`): 30,000 packets at 1,000 a second, no jitter, and a
latency of four round trips.

**The sender resends everything behind a gap.** The timeout in
`protocol/sender/buffer.rs` runs for each packet. The cumulative ACK stalls at a
gap, so packets that already arrived behind it time out too. Resent packets as a
share of those sent, today and with the timeout only on the oldest
unacknowledged packet:

| Round trip | Loss | Now | Oldest only |
| ---: | ---: | ---: | ---: |
| 10 ms | 5% | 14.7% | 5.1% |
| 50 ms | 1% | 28% | 1.0% |
| 50 ms | 5% | 94% | 5.6% |
| 100 ms | 1% | 55% | 0.9% |
| 100 ms | 10% | 162% | 11.4% |

**The receiver backs off its loss reports.** `LostPacket::k` in
`protocol/receiver/buffer.rs` makes repeats wait 2, 3, then 4 round trips, so a
packet gets about two chances. libsrt repeats its whole loss list about twice per
round trip. Undelivered packets with a sender that resends only on a loss
report, as libsrt publishers do, today and with a repeat every round trip:

| Round trip | Loss | Now | Every round trip |
| ---: | ---: | ---: | ---: |
| 50 ms | 5% | 17 | 2 |
| 50 ms | 10% | 97 | 24 |
| 100 ms | 5% | 15 | 0 |
| 100 ms | 10% | 119 | 10 |

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Advertise `NAKREPORT` in the handshake (rejected: leave it unset). The
  receiver already repeats its loss reports. In libsrt 1.5.4's source, a sender
  that does not see the flag resends everything unacknowledged when ACKs stall,
  the first fault again.

Steps, landing together:

1. Time out only the oldest unacknowledged packet, keeping the retry of the last
   packet sent, which no later packet can reveal as lost.
2. Repeat a loss report every round trip instead of backing off.
3. Add `NAKREPORT` to `SUPPORTED` in `packet/control/srt.rs`.
4. Bound the retransmitted share and the undelivered count in the simulator's
   tests. None bounds retransmits today.

Do not split them. The needless resends hide the slow reports today: at 50 ms and
10% loss between two kodecs peers, the first step alone raised undelivered packets
from 10 to 76, and both together gave 9.

In passing: `Output::has_retransmission` scans its whole queue on each call, so
keep a count, and let the receive buffer grow on demand instead of allocating
every slot at connect (about 700 KB a connection, by estimate).

Run `just interop` against libsrt in both directions, and the klaw ARQ models.
Issue [#390](https://github.com/moq-dev/kodecs/issues/390) may be a separate
fault, a loss report lost before the first round trip is measured, so test it but
do not claim to close it without a reproduction.

## Related

- [Clock drift](/quest/m1/kodecs-srt-drift.md) - the other SRT playout fault
