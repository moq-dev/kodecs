# Fuzzing kodecs-h264

`stream` parses an Annex B stream and checks that each SPS, PPS, and slice header
that parses writes back out to the same values. It starts with the checked-in
streams in `tests/data`.

`encode` encodes a few runs of small pictures drawn from the input in any profile, at a
fixed QP or a bitrate it retunes, over up to 16 references, marking long-term ones and
recovering from them past where `frame_num` wraps. It checks that several threads write
the same bytes as one, and that the stream decodes to the encoder's reconstruction, also
in a receiver that loses pictures until a recovery or a key frame.

`split` decodes an Annex B stream twice, each NAL unit whole and then pushed in
pieces split at random (a hash of the stream seeds the splits), and checks both give
the same pictures, each ready by the end of the same unit, and the same error for
each unit.

`access_units` decodes an Annex B stream an access unit at a time and checks that each
yields at most one picture, that none both comes out and is reported lost, and that a
stream with no loss outputs what it does a NAL unit at a time.

`kernels` runs the generated luma motion compensation at every block width against its
scalar twin, on buffers exactly as long as the block needs, each flush against an
inaccessible guard page at its start and then its end, so any access a byte outside
faults. On an x86-64 CPU with AVX2 it forces the generated SSE2 path, then runs the AVX2 one.

Keep fixed inputs under `fuzz/regressions/<target>/` for replay in `just test`.

```bash
nix develop --command just fuzz encode -- -max_total_time=300
nix develop --command just fuzz stream -- -max_total_time=300
nix develop --command just fuzz split -- -max_total_time=300
nix develop --command just fuzz access_units -- -max_total_time=300
nix develop --command just fuzz kernels -- -max_total_time=300
```
