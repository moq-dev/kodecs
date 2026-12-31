# Fuzzing kodecs-mpegts

Coverage-guided fuzzing of what a transport stream reaches in this crate, and of the
schedule that writes one.

Run from the workspace root.

```bash
nix develop --command just fuzz mpegts_demux
```

| Target | Engine |
| --- | --- |
| `mpegts_demux` | framing, tables, PES, sections and video, as an import reads a stream |
| `mpegts_mux_rate` | the multiplex rate measured from PCRs |
| `mpegts_pes` | one PES or SCTE-35 section parsed, rebased and packetized |
| `mpegts_psi` | PAT, PMT and SI sections, and their descriptors |
| `mpegts_release_clock` | when each packet of a stream is released |
| `mpegts_schedule` | units and tables laid out as slots and packets |
| `mpegts_sections` | sections off packets at any offset, and their SCTE-35 splice times |
| `mpegts_step` | clock steps and identity changes of a stream |
| `mpegts_video` | access units and picture times from Annex B |

Extra arguments pass through to libFuzzer, so `just fuzz mpegts_demux -- -max_total_time=300`
bounds a run, and `just fuzz --minimize mpegts_demux` shrinks the corpus instead. The Fuzz
workflow runs each target for five minutes nightly, caches the corpus after each run,
minimizes it weekly and on manual runs, and uploads failure inputs as workflow artifacts.

## How it fits together

The target bodies are not in `fuzz_targets/`; they are in kodecs-mpegts's `fuzz` module
(`src/fuzz.rs`), whose files each open with their input's layout, so `just test` replays them on
the pinned stable toolchain.

`just fuzz` regenerates `seeds/` from `kodecs_mpegts::fuzz::seeds()` before each run, then
passes `corpus/<target>/` first (libFuzzer writes what it discovers to the first
directory) and `seeds/<target>/` second, so the generated seeds stay read-only. The seeds are
broadcast captures in `src/fuzz/captures/` and streams written to cover what those lack.

The crate forbids unsafe code, so its shims and `tests/fuzz.rs` share the counting allocator
in `tests/counting/`, and a target fails if none is registered.

## What the targets assert

Nothing panics, and:

- Heap held, heap allocated, and steps of the engine's inner loops stay under a line in the
  input's length. A schedule's output is as long as its rate and span, so there only the heap
  held is, and the steps one slot takes stay under a line in the bytes queued.
- A stream reads the same whole or in chunks, and a PES the same whole or in fragments.
- Every payload byte pushed into a schedule comes out once, in order on its PID, in slots of
  the declared length that open on the clock, and no section is interrupted.
- A schedule takes no unit that decodes later than a receiver may hold it for, and at a rate leaves
  none placed waiting to begin for longer than the window or a second, and as long again where its own
  PID holds it up.
- Sections, PES and descriptors written read back the same, and a time shifted there and back
  is unchanged.
- Where the caller places packets changes no section's bytes, and a splice's lead is what a
  field-by-field reading of ANSI/SCTE 35 gives.
- A constant-rate multiplex is measured at its rate.

## When something fails

Fix the bug, then commit the input under `../tests/fuzz-regressions/<target>/`, which `tests/fuzz.rs`
replays as part of the normal test suite.
