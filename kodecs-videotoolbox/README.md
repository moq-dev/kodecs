# kodecs-videotoolbox

`kodecs-videotoolbox` provides typed H.264 and H.265 hardware sessions over
Apple's VideoToolbox framework on macOS and iOS. It uses the `objc2` bindings,
with no C headers or `bindgen` step.

The portable core validates even 4:2:0 dimensions, frame rates, bitrates and
quantizer bounds. It converts strict Annex-B access units to four-byte AVCC or
HVCC samples, extracts VPS/SPS/PPS parameter sets, checks for 8-bit 4:2:0, reads the
presentation reorder depth, then reconstructs self-contained Annex-B keyframes
from VideoToolbox samples. These helpers and their unit tests run on Linux.

On Apple targets the synchronous encoder requires hardware acceleration,
requests no frame reordering, reports the QP and rate controls that the session
accepted, and supports both CPU I420 uploads and retained NV12 `CVPixelBuffer`
surfaces. The decoder requests NV12 output and retains each returned pixel
buffer for zero-copy handoff. Session callbacks finish before a call returns,
and `Drop` waits for pending callbacks before invalidating the session.

Hardware tests are ignored by default because they require Apple Silicon
VideoToolbox. Nightly lints the crate and runs the other tests on a hosted
macOS runner, and the merge queue type-checks the Apple code from Linux, so
run the hardware tests on a capable Mac when you change it:
`nix develop --command just videotoolbox --include-ignored`.
