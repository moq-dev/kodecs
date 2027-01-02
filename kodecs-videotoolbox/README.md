# kodecs-videotoolbox

`kodecs-videotoolbox` provides typed H.264 and H.265 hardware sessions over
Apple's VideoToolbox framework on macOS and iOS. It uses the `objc2` bindings,
with no C headers or `bindgen` step.

The portable Rattle core validates even 4:2:0 dimensions, frame rates, bitrates and
quantizer bounds. It converts strict Annex-B access units to four-byte AVCC or
HVCC samples, extracts VPS/SPS/PPS parameter sets, checks for 8-bit 4:2:0, reads the
presentation reorder depth, then reconstructs self-contained Annex-B keyframes
from VideoToolbox samples. These helpers, the decoder's sequence and reorder state
and the bounded callback queue run on Linux, under unit tests, Miri and a
[fuzz target](fuzz/README.md).

The proofs cover 64-bit MIR, including the reorder bound and atomic parameter
updates. The Rust shell adapts the H.264 sequence parser and its DPB limits,
owns hardware surfaces, and synchronizes callbacks. Tests compare the generated
Rust with Rust oracles on 32- and 64-bit targets. Git builds use the workspace
Nix shell and `just rattle-check`. Published archives include the translation
and build with plain Cargo.

## Pipelined hardware sessions

On Apple targets both sessions require hardware acceleration. The encoder
disables frame reordering, reports the accepted QP and rate controls, and
supports CPU I420 uploads and retained NV12 `CVPixelBuffer` surfaces. The
decoder retains each NV12 output for zero-copy handoff.

The 0.2 API replaces `Encoder::encode`, `Decoder::decode` and `Decoder::finish`.
Submit a surface or one Annex B access unit with `submit`. Call `receive` until
it returns `Ok(None)` to take the outputs ready now. At the end of a batch,
`flush` waits for callbacks, makes any reordered pictures available and leaves
the session open. Call `receive` again to drain the results. A single-frame
caller can use that same sequence.

The default bound of two submissions lets the next frame overlap the previous
one. Configure `Config::pipeline_depth` or call `Decoder::set_pipeline_depth`
before opening a stream. Completed output still occupies capacity until
received. On `Error::Full`, keep the input, receive output and submit that
input again once space is available. An encoder can buffer output internally,
so use `flush` if a blocking drain is needed. A decoder can also hold the SPS
reorder depth (at most 16 pictures). Use `Decoder::low_delay` for input
guaranteed to arrive in presentation order.

Flushing releases reordered pictures but preserves decoder references for
continuous playback. A backward random-access timestamp signals a seek. For
a forward seek to an HEVC CRA, open a new decoder or submit an end-of-sequence
NAL before the CRA. Otherwise the decoder treats it as continuous playback
and attempts to decode leading RASL pictures that need earlier references.

Encoder output follows submission order even for repeated timestamps. Dropped
frames produce no output unless forbidden, in which case the encoder reports
`Error::Dropped`. A missed keyframe request is retried only after its own
callback reports the miss. Encoder callback errors come from `receive` after
earlier packets, even when the caller flushes first.

Decoder submission errors close the session. Callback errors fence the batch
and suppress dependent pictures until a successful random-access picture,
including one already submitted. Earlier decoded pictures remain available.
On a format change the new sequence can start immediately, with any pending
error from the old sequence reported on the next `receive`. Session teardown
waits for callbacks and invalidates the session before releasing the context.

`PixelBuffer::import` is `unsafe`: the caller promises that its visible pixels
are initialized and that nothing writes to the buffer while the surface, its
clones, or an encoder they were submitted to are using it.

Hardware tests are ignored by default because they require Apple Silicon
VideoToolbox. Nightly lints the crate and runs the other tests on a hosted
macOS runner, and the merge queue type-checks the Apple code from Linux, so
run the hardware tests on a capable Mac when you change it:
`nix develop --command just videotoolbox --include-ignored`.
