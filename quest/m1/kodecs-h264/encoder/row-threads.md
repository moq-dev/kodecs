# [L] Encode macroblock rows on several threads

## Goal

The encoder's `Config` gains `threads`, defaulting to 1. Any thread count
produces the same bytes as one thread, and more threads encode a picture sooner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit), superseding the
2026-12-12 line that kept multithreading dropped:

- ✅ Rows in a wavefront, byte-identical at any thread count, with `threads`
  defaulting to 1 (rejected: one slice per thread, which costs compression and
  changes the stream with the thread count; kernels only).

Not prototyped, so start with the wavefront on a fixed quantizer and measure it
before finishing the rest:

- Each row runs about two macroblocks behind the row above, so its left, top,
  and top-right neighbors are ready. Use scoped threads owned by the encoder
  call, sized once from the config, with no global pool.
- Each row writes its macroblocks to its own `BitWriter`. Join them in order. Two
  things depend on what came before the row, so the join writes them:
  `mb_skip_run`, which crosses rows, and PCM macroblocks, whose samples align to
  the slice's bytes and not the row's. A row therefore ends its current run of bits
  at each PCM macroblock and records the samples apart. Test a PCM macroblock at
  every bit offset, after a skip run that crosses rows.
- The CAVLC coefficient contexts need only the left and top totals. Falling back to
  PCM depends on one macroblock's own CAVLC size, and the quantizer is constant
  over a picture, so none of these orders the rows.
- Intra prediction reads unfiltered samples, so deblocking stays far enough
  behind reconstruction.
- A rate-control retry recodes the whole picture on the same threads.
  An attempt stops after the first row past half the complexity that overruns the room
  left, in row order, so the join decides where.

Test 1, 2, 3, and 8 threads against each other byte for byte, across the
encoder's existing property and fuzz inputs, including widths and heights below
the thread count. Run the row handoff under ThreadSanitizer, or model it with
klaw. Report the 720p and 1080p speed-up at 2, 4, and 8 threads on an idle host.
