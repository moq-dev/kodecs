# kodecs-mp4

Record a seekable MP4, recover an interrupted recording, or stream fragmented
MP4 (fMP4/CMAF). The API is sans-I/O. You own the input, output, seeks and
durability. Box layouts are private. The crate transports codec configuration
bytes and compressed samples without decoding them.

Run `cargo run -p kodecs-mp4 --example record -- silence.mp4` in the workspace
to mux and demux Opus packets, write a chapter, and read the recording back.

## Stream fragments

Give `Mux` the same budgets as the reader. Times are integral media ticks.
The first output slice holds the `moof` and `mdat` header. Subsequent slices
borrow the samples. A run has one field layout. ISO BMFF forbids setting both
first-sample flags and per-sample flags in a `trun`.

```rust
use kodecs_mp4::fmp4::{Demux, Event, Input, Limits, Mux, Run, RunFlags};

let limits = Limits { metadata: 4096, samples: 50, media: 4096 };
let packet = [0xf8, 0xff, 0xfe];
let sample = Input::new(&packet, 960, 0);
let mut fragment = Vec::new();
let end = Mux::new(limits).fragment(Run::new(1, 1, 0, RunFlags::Inherited), &[sample], |b| {
    fragment.extend_from_slice(b);
})?;
assert_eq!(end, 960);

let mut reader = Demux::with_limits(limits);
let mut payload = Vec::new();
for bytes in fragment.chunks(2) {
    reader.push(bytes, |event| match event {
        Event::Start(sample) => assert_eq!(sample.size, 3),
        Event::Data(span) => payload.extend_from_slice(span),
        Event::End => assert_eq!(payload, packet),
        _ => {}
    })?;
}
reader.finish()?;
assert_eq!(payload, packet);
# Ok::<(), kodecs_mp4::Error>(())
```

Feed an initialization segment first when samples depend on track defaults
or edits. Each sample has one `Start`, one or more borrowed `Data` spans, and
one `End`. A single input chunk can cross several samples.

For explicit byte counts, call `Stream::step` on nonempty input and pass
the unconsumed suffix to the next call. `Signal::Init(body)` and
`Signal::Fragment(body)` borrow the complete `moov` or `moof` body from
the stream until you step again.

Call `finish()` at EOF to check for truncation. It consumes either reader.
If `push`, `step` or `set_defaults` fails, keep the original error. All
later calls return `Error::State`, even if earlier events were delivered.

Use `Demux::standalone(limits)` for fragments received without a file
origin. Supply cached track defaults with `set_defaults`. This reader
rejects absolute offsets, empty samples and missing durations before a
later sample in the same track fragment. The regular reader can resolve
absolute offsets from the start of the stream and skips empty samples.
Both report the first out-of-bounds sample relative to its media payload.

`Mux::fragment` derives sample sizes from the byte slices. Set
`run.explicit_sizes = false` to omit the size column when every sample
matches `run.defaults.size`. Choose one flag mode when creating the run.

- `RunFlags::Inherited` uses the track defaults.
- `RunFlags::First(flags)` overrides only the first sample.
- `RunFlags::PerSample(&flags)` requires one `u32` per sample in decode
  order. Use this to preserve an explicit flags column, even for zeros.

`Mux::new(limits)` writes CMAF's explicit `default-base-is-moof` flag.
For byte compatibility with fragments written by mp4-atom 0.18.0, use
`Mux::mp4_atom(limits)`. It uses an implicit base for the single track,
prefers signed offsets and writes a lone sample's flags in the run header.
Use `None` for omitted fields. When only some durations are known, it
writes zero for each unknown duration. Such a run can preserve presentation
timestamps even when a standalone reader cannot reconstruct decode times.

## Record and index

Start with `ftyp` and a fragmented `moov` from `Mux::init` or another packager.
Pass `Brands { major, minor, compatible }` with a `FourCC` major brand, a
`u32` minor version and a slice of compatible `FourCC`s. Each `InitTrack`
has a `NonZeroU32` ID and timescale. Only `TrackKind::Video { width, height }`
takes pixel dimensions. Audio and text tracks write zero dimensions.

Use clear media only. Recording and repair cannot preserve encryption records
or sample auxiliary data.
The header reserves 16 bytes and leaves the fragmented movie playable.
Append each returned prefix and the **unchanged** fragment. For large
recordings pass only the `moof` and finite `mdat` header to `Writer::fragment`,
then stream exactly the declared payload to the file. The writer stores
sample metadata, never the payload. Its final index uses 64-bit chunk offsets
(`co64`) even when the file is small.

```rust
use kodecs_mp4::{
    fmp4::Limits,
    mp4::{Index, Operation, Writer},
};
use std::io::{Read, Seek, SeekFrom, Write};

// A single fragment in memory for this example. Use one writer per file.
fn record(file: &mut std::fs::File, init: &[u8], fragment: &[u8])
    -> Result<Index, Box<dyn std::error::Error>>
{
    let limits = Limits { metadata: 2 << 20, samples: 131_072, media: u64::MAX };
    let (mut writer, header) = Writer::new(init, limits, None)?;
    file.write_all(&header)?;
    file.write_all(&writer.fragment(fragment, &[])?)?;
    file.write_all(fragment)?;
    for op in writer.finish(&[])?.operations() {
        match op {
            Operation::Truncate(len) => file.set_len(len)?,
            Operation::Write(offset, bytes) => {
                file.seek(SeekFrom::Start(offset))?;
                file.write_all(bytes)?;
            }
            Operation::Sync => file.sync_all()?,
            _ => return Err("unsupported operation".into()),
        }
    }
    // For a small file only. Use Indexer for a large file.
    file.rewind()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Index::parse(&bytes)?)
}
```

Open a new, empty file for reading and writing, without append mode. If a
fragment append fails, discard the writer and recover with `Repair`.
After a failed `Writer::fragment`, `Repair::push`, or `Indexer::push`, further
writes, pushes and finish calls on that handle return `Error::State`.
Both `Writer::finish` and `Repair::finish` borrow the index, so you can
correct rejected chapters and retry. Complete
the operations in order. The trailer must be durable before switching the
reserved box to an extended-size `mdat`. A finish writes chapters as both a
Nero `chpl` list and QuickTime text samples referenced by `tref/chap`.

To recover a recording, start `mp4::Repair` with its length and the same
limits. Supply each `next_range()` to `push`, then call `finish(&[])` to keep
verified chapters. Apply the returned operations as above. `None` means the
file already matches. Use `mp4::Indexer` the same way to index large files
without reading the media. Check requested metadata lengths against your
memory budget before allocating. Both operations need a stable snapshot.

## Inspect codec records

`Init` and `Fragment` validate the header first and check individual tracks
and entries during iteration. For `mp4a`, `entry.config` contains raw
`esds` DecoderSpecificInfo bytes. Only object type indication `0x40`
identifies an MPEG-4 AudioSpecificConfig.

```rust
use kodecs_mp4::{Init, Result};

fn inspect(init: &[u8]) -> Result<()> {
    for track in Init::parse(init)?.tracks() {
        for entry in track?.entries() {
            let entry = entry?;
            let esds = entry.audio.and_then(|a| a.esds);
            if esds.is_some_and(|d| d.object_type_indication == 0x40) {
                println!("AudioSpecificConfig: {:?}", entry.config);
            }
        }
    }
    Ok(())
}
```

## Verification and provenance

Rattle proves termination and panic freedom of the native MIR against a
64-bit model of `core` and `alloc`. Tests and differential fuzzing cover the
generated Rust, its isolated runtime, and the Rust adapters separately.
Git builds use the workspace Nix shell and snek. Packaged builds use plain Cargo.

Field layouts and fixtures are adapted from
[mp4-atom v0.18.0](https://github.com/kixelated/mp4-atom/tree/v0.18.0),
copyright 2024 Luke Curley, under MIT OR Apache-2.0. Both license texts are
included. The recording and repair algorithms follow
[moq-mux](https://github.com/moq-dev/moq/tree/a37df1a8b4/rs/moq-mux)
under the same licenses. Its legacy chapter test produced
`legacy-chapters.mp4`. The `faststart.mp4`, `bframes.mp4` and `hybrid.mp4`
fixtures come from moq-mux at `3e41ecec56`.
