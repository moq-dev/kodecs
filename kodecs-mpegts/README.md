# kodecs-mpegts

A sans-io MPEG transport stream engine for 188-byte packets. The caller owns
I/O, clocks and delivery. The crate reads and writes packets, reassembles
sections and PES, recovers PCR timing and schedules output on a T-STD grid.

## Safety and verification

The pure-integer cores for framing, demux, video timing, clocks, health,
rate and scheduling use native Rattle with `#![total]` and `#![never_panics]`.
Rattle proves termination and panic freedom on the 64-bit `core` and `alloc`
MIR. This includes the packet cursor, PAT and PMT routing, access-unit
boundaries and PES timestamp ownership, conversion from picture order counts to
presentation time, continuity verdicts and TR 101 290 timers, the packet, PES and
section writers, section reassembly, PAT and PMT fields, SCTE-35 splice
times, release-clock probing and run cutting, stream step lookahead and inline
PID bitsets, and the schedule including its slot lattice, transport buffers and
Bsys, what waits on each PID, which packets each slot takes, PSI hold validation,
and slot wire layout. `specs/Allows.antt` holds the
header, clock and slot arithmetic to no allocation and the rest to fallible allocation.

When the allocator refuses the core, the call returns `Error::OutOfMemory` or
`schedule::Error::OutOfMemory`. A `demux::Demux` that ran out keeps failing, so replace it. A
`schedule::Schedule` fails until `schedule::Schedule::clear`. Retry a refused
`release_clock::Clock::push` with the entire input, even when a later packet failed.
`packet::PatReader::push`, `packet::SectionReassembler::push` and `step::Steps::judge`
also return a `Result`. The Rust shells still grow ordinary vectors, maps and
`Bytes` buffers that can abort the process on allocation failure.

The Rust shells forbid `unsafe`. They retain the `bytes::Bytes` buffers, the
data attached to units, `std::time::Instant` arrivals and public APIs, search for Annex B start codes,
and call `kodecs-h264` and `kodecs-h265` for NAL classification, parameter
sets and picture order. The generated `mir2rs` runtime contains isolated
`unsafe` code. Rust tests, property tests, conformance checks, fuzz replay and
`klaw` models of every bounded history of a multiplex, a clock and a schedule
cover the translation, `rustc`, shells and codec integration outside the
MIR proof.

## Reading a stream

Feed `demux::Demux` one chunk at a time with its monotonic arrival and optional
sender wall time. Read whole packets with `next()`, then call `drain()` to
discard consumed bytes while retaining any partial packet.
If the packet size is unknown, collect the opening bytes in a scratch buffer
and call `packet::Framer::probe` as more arrive. It discards leading junk, returns
`Ok(true)` for 188-byte framing and rejects 192- and 204-byte framing.
If it still returns `Ok(false)` at end of input, call it once more with
`eof = true` so two sync bytes can establish the packet size on short streams.

```rust
use kodecs_mpegts::Pid;
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::write::{NULL_PACKET, adaptation_packet};
use std::time::Instant;

let mut demux = Demux::default();
let clock = Pid::new(0x100).unwrap();
let bytes = [adaptation_packet(clock, Some(27_000_000)), NULL_PACKET].concat();
for chunk in bytes.chunks(100) {
    demux.push(chunk, Instant::now().into());
    while let Some(packet) = demux.next()? {
        assert!([clock, Pid::NULL].contains(&packet.pid));
    }
    demux.drain();
}
assert_eq!(demux.clock(clock).and_then(|clock| clock.last()).map(|pcr| pcr.raw), Some(27_000_000));
demux.finish();
# Ok::<(), kodecs_mpegts::Error>(())
```

The demultiplexer keeps each PID's continuity counter, and nothing else does. Give a
`packet::SectionReassembler` or `pes::Sections` every packet on its PID with that packet's
`demux::Packet::continuation`, which drops a partial section when the chain breaks. Drop a partial PES yourself.
Where no `Demux` reads the packets, `health::Multiplex` judges them.

It also keeps the clock of each PID with a PCR, reads the PMT of every program and counts the
TR 101 290 errors. Take the program's `clock::ProgramClock` from `demux::Packet::clock`: it places
a PES in time, says how long the program has run and measures the multiplex rate. Report each PTS with
`demux::Demux::pts` and read the counts from `demux::Demux::errors`.

Keep the clock's `mux_rate::Verdict` rather than its rate alone, which can't tell one measured to vary
from one not measured yet, and start a later session on the same multiplex from it with
`demux::Demux::with_verdict`.

Use one shared `pes::Staging` budget per program for `pes::Header`,
`pes::Pes` and `pes::Sections`. A `video::Assembly` takes ownership of PES reservations.
Time one access unit at a time with `video::Clock`, supplying retained
parameter sets when `bootstrap` requests them and calling `commit` after
accepting the picture. Explicit PTS values use 90 kHz ticks. PCR samples use
27 MHz ticks.

## Writing a stream

Build program tables with `psi` and packetize sections and PES before
queueing them on a `schedule::Schedule`. Use `Schedule<()>` when no delivery data
is needed. Otherwise call `schedule::Schedule::complete` for each item carried by the
next unit. `schedule::Slot::layout` returns each batch at the packet count
through which its bytes have gone out, including clock and padding packets.
Assign continuity counters with `write::number` in that final wire order.

The schedule alone repeats tables. Call `schedule::Schedule::lead` with a shared
`schedule::Psi` ahead of the unit that needs a new version of the program tables
or tunes a receiver in, and `schedule::Schedule::set_si` when a version of an SI
table takes over. While media goes out, the PAT and PMT in force go out every
100 ms and each SI table at its period. `schedule::Slot::tables` names the
version a slot puts in force.

`schedule::Schedule::push` refuses a unit that no receiver could take, and queues
nothing: one too large for its decoder buffer, one that its own PID holds up for too
long, or one that decodes further after it is sent than ISO 13818-1 lets a receiver
hold it. That is a second, ten for MPEG-4, AVC, HEVC, VVC, EVC and LCEVC, or a minute
for still pictures, by the stream types and descriptors of the tables led. Skip a
refused unit and the export goes on. Once
`schedule::Schedule::advance` fails, though, the export has ended: the multiplex rate
is too low for the media, or left a unit `schedule::Unit::placed` at a time waiting
to begin for longer than both the window and a second.

`schedule::Schedule::set_rate` pads the output to a constant rate. Ask
`schedule::Schedule::fits` whether one carries what each PID may send, as a
`schedule::Demand`. Raise a rate that a sender declares to two packets a slot
(`2 * schedule::PACKET`): `schedule::MIN_MUX_RATE` is the lowest taken, and leaves other
media next to nothing.

A sender's times decide how many slots there are to lay out, not how much it sends. Lay
one as the output is read, while `schedule::Schedule::settled` names one, rather than
queueing them all.

A schedule counts time from `schedule::Schedule::origin` before the media's zero, so
frames decoding up to `schedule::LEAD` before it still go out in time. Add the
origin to every media time queued, and convert each slot's PCR back with
`schedule::Schedule::on_wire` before writing the clock packet.
