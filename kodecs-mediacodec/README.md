# kodecs-mediacodec

Typed Android NDK `AMediaCodec` H.264 and H.265 hardware video. Building and decoding need API level
28 or later. Encoding also needs a codec that reports its input layout; see [Encoding](#encoding).
The crate needs no C headers and is independent of MoQ. Its sans-IO state machine and sample layouts
are built and tested on every host. On targets other than Android, opening a codec returns
`Error::Unsupported`.

## Encoding

`encode::Encoder` accepts an `I420` picture with explicit strides and emits Annex-B `EncodedFrame`
values. Set `keyframe` on an input to request a keyframe there. Each keyframe carries its distinct
parameter sets in dependency order (VPS for H.265, then SPS and PPS), after any leading access unit
delimiter. Sets in the keyframe replace cached sets of the same kind. The encoder fills missing
kinds from the cache and returns `Error::Codec` if any required kind is still missing.

```rust,no_run
use std::num::NonZeroU32;
use kodecs_mediacodec::{Codec, Config, Error, FrameRate, encode::{Encoder, I420}};

fn encode(planes: [&[u8]; 3]) -> Result<(), Error> {
    let n = |value| NonZeroU32::new(value).unwrap();
    let config = Config::new(Codec::H264, n(1280), n(720), FrameRate::new(n(30), n(1)), n(2_000_000));
    let mut encoder = Encoder::new(config)?;
    let [y, u, v] = planes;
    encoder.encode(I420::packed(config.width, config.height, y, u, v)?, 0, true)?;
    encoder.finish()?;
    while let Some(unit) = encoder.receive()? {
        println!("{} bytes at {}", unit.payload.len(), unit.timestamp);
    }
    Ok(())
}
```

Pictures reach the codec as NV12, padded to the row stride and plane height the device asks for. The
codec must report both, as `stride` and `slice-height`, on its input format. Any even size can then
be encoded if the device supports it. Without them `Encoder::new` returns `Error::Codec` rather than
guessing the layout. Encoding is verified on Android 17 (API level 37). Stock Codec2 encoders on
Android 10 and 11 (API levels 29 and 30) omit both and fail this way.

## Decoding

`decode::Decoder` accepts complete Annex-B access units, starting at a keyframe with its parameter
sets. Take pictures with either method:

- `receive_hardware` returns a `HardwareFrame` holding an `AHardwareBuffer` for EGL or Vulkan,
  without a copy.
- `receive` copies the visible picture into packed I420.

Call one until it returns `None` after every `decode`, and again after `finish`. The decoder has
eight output slots, and each `HardwareFrame` keeps one until it is dropped. `Error::Full` means
frames hold every slot: drop some, then retry the call.

## Native executables

Android delivers finished work on the process's binder threads. Every app has them, but a native
executable, such as one run from `adb shell`, must call `ABinderProcess_startThreadPool` from
`libbinder_ndk.so` itself. Without them a codec takes a few pictures and then fails with
`Error::Stuck`.

## Verified devices

| Device | Android | Codecs | NDK |
| --- | --- | --- | --- |
| Pixel 8a (`akita`, Tensor G3) | 17 (API level 37) | H.264 and H.265, encode and decode | 27.3.13750724 |

CI never runs the Android code. The merge queue type-checks it and its tests for `aarch64-linux-android`,
and tests the sans-IO state machine and sample layouts on Linux, Miri included. GitHub's runners have no
MediaCodec hardware, so only a run on a device catches a runtime fault in the codec, `AImageReader`,
or `AHardwareBuffer` calls. Run the device tests when you change them.

The device tests need Android hardware. Link them for `aarch64-linux-android` with the NDK's
`aarch64-linux-android28-clang`, push the test binary with `adb`, and run it with
`--include-ignored android::` to cover both the FFI checks and the hardware tests.

## Measuring upload and backpressure

Run `just bench -- -p kodecs-mediacodec --features fuzz --bench upload` in the development shell.
The benchmark uses the test hooks to write a packed I420 picture into a tight or padded NV12 slot
at 1080p and 2160p. It checks the bytes before timing. Throughput counts submitted bytes, including
padding up to the last visible chroma pair. Each layout has a same-size `memcpy` control.

On the device, run the release test binary with
`--ignored --exact android::test::h264_full android::test::h265_full --nocapture --test-threads=1`.
These tests hold all eight image slots to force backpressure. They report time spent in calls
returning `Error::Full` and check every picture after releasing slots and retrying. Input dequeue
is nonblocking. When there is no input, the codec waits briefly for output unless the caller
must release an image first.
