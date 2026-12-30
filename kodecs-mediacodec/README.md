# kodecs-mediacodec

Typed Android NDK `AMediaCodec` H.264 and H.265 hardware video for API level 26 and later.
The crate needs no C headers and is independent of MoQ. Its sans-IO state machine and sample layouts
are built and tested on every host. On targets other than Android, opening a codec returns
`Error::Unsupported`.

## Encoding

`encode::Encoder` accepts an `I420` picture with explicit strides and emits Annex-B `EncodedFrame`
values. Set `cut` on an input to request a keyframe there. Parameter sets are cached and prepended
to a keyframe that arrives without them.

```rust,no_run
use std::num::NonZeroU32;
use kodecs_mediacodec::{Codec, Config, Error, FrameRate, Timestamp, encode::{Encoder, I420}};

fn encode(planes: [&[u8]; 3]) -> Result<(), Error> {
    let n = |value| NonZeroU32::new(value).unwrap();
    let config = Config::new(Codec::H264, n(1280), n(720), FrameRate::new(n(30), n(1)), n(2_000_000));
    let mut encoder = Encoder::new(config)?;
    let [y, u, v] = planes;
    encoder.encode(Timestamp::ZERO, I420::packed(config.width, config.height, y, u, v)?, true)?;
    encoder.finish()?;
    while let Some(unit) = encoder.receive()? {
        println!("{} bytes at {:?}", unit.data.len(), unit.timestamp);
    }
    Ok(())
}
```

Pictures reach the codec as tightly packed NV12. Android reports a device's own input layout only
from API level 28, so the crate cannot detect one that differs. On a device that pads rows, a width
that is not a multiple of its alignment encodes sheared. On one that pads the luma plane's height, a
height that is not a multiple of its alignment, such as 1080, encodes with displaced chroma. Widths
that are a multiple of 64 and heights that are a multiple of 16 are the safest choice.

## Decoding

`decode::Decoder` accepts complete Annex-B access units, starting at a keyframe with its parameter
sets. Take pictures with either method:

- `receive_hardware` returns a `HardwareFrame` holding an `AHardwareBuffer` for EGL or Vulkan,
  without a copy.
- `receive` copies the visible picture into packed I420.

Call one until it returns `None` after every `decode`, and again after `finish`. The decoder has
eight output slots, and each `HardwareFrame` keeps one until it is dropped. `Error::Full` means
frames hold every slot: drop some, then retry the call.
