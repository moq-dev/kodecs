# Migrating kodecs-vaapi

## 0.10 to 0.11

The libva bindings are private. The crate no longer depends on `anyhow`.
The bitstreams, queue depths and default latency stay the same.

### Devices and errors

Keep `DrmDeviceIterator`, `Display::open_drm_display`, `Display::open`,
`Display::ptr_eq` and `Display::query_vendor_string`. Replace raw profile,
entrypoint and image-format queries with `decode::probe(&display, codec, profile)`,
`encode::probe(&display, codec)?.check(width, height)` and `vpp::probe(&display)`.
Pass an open handle to `vpp::Processor::with_display` to use the same display.
Named device failures retain `OpenDrmDisplayError` and its loader, OS or driver
cause. Automatic selection reports the nodes it tried in `NoDevice`.

Replace the root `Error` and `anyhow::Result` with the operation's error type.
Use `?` to propagate errors into an application error.

- Match `encode::Error::QueueFull` to receive before resubmitting. Match
  `encode::Error::Refused(_)` to try `submit_nv12` for the same frame.
  `vpp::Error::Refused(_)` covers both import and conversion refusals.
  Other failures, including `Driver(VaError)`, give no reason to blacklist
  a format or modifier. Recreate a poisoned session.
- Decoder setup, probing and `ExportedFrame::download` return `decode::Error`.
  For submission and receipt, keep matching `decode::DecodeError::kind`.
  Use `DecodeErrorKind::Driver(status) if status.is_decoding_error()` for
  a failed picture. This replaces comparing a raw VA status. A failed sync
  loses the picture. `DecodeErrorKind::Surface` from `receive_exported`
  leaves it queued for `receive(&mut pixels)` without resubmission.
- `dmabuf::Error` describes an unknown DRM code or an invalid layout, crop,
  plane count or size. Inspect `std::error::Error::source` for underlying
  codec or driver failures.

### DMA-BUF and video processing

Use `dmabuf::Format::try_from(drm_code)` and `format.drm_format()` at DRM
boundaries. `DmaBuf::format()` replaces `fourcc()`. Packed names follow byte
order, so DRM XRGB8888 is `Format::Bgrx`. DRM YUV420 is `Format::I420`.

Replace `Display::create_surfaces`, `UsageHint` and `ImageMut` with a tightly
packed upload. Supply NV12 as Y then UV, I420 as Y then U then V, and BGRX
as four bytes per pixel. The processor handles image offsets, pitches and
synchronization. The exported descriptor owns its fd.

```rust,no_run
# fn upload(pixels: &[u8]) -> Result<(), kodecs_vaapi::vpp::Error> {
use kodecs_vaapi::{dmabuf::Format, vpp::Processor};

let processor = Processor::open()?;
let frame = processor.upload(Format::Bgrx, (640, 480), pixels)?;
let buffer = frame.into_dmabuf()?;
assert_eq!(buffer.drm_format, Format::Bgrx.drm_format());
# Ok(())
# }
```

`Processor::import(buffer)` replaces `DmaBuf::import` and returns an opaque
`vpp::Frame`. Wait for the producer fence first. Keep the producer lease
until all reads complete. `processor.blit(&frame, format, size, input_color,
output_color)` returns a new frame. Use `into_dmabuf()` for a single composed
layer and set its color if known. For pooled NV12 and CPU download, use
`processor.resize(&frame, size, input_color, output_color)` directly. It
returns a `decode::ExportedFrame` with a caller-settable timestamp.

For decoder or resize output, replace the raw PRIME layer arrays with
`frame.layers()` and `layer.planes()`. Each plane has an `object_index` into
`frame.objects()`, a byte `offset` and a byte `pitch`. Check the layer's
`drm_format` and object count before importing a single-object layout.
Use the visible `frame.width` and `frame.height` with the exported pitches.
Keep the frame alive even after `object.try_clone_fd()` until the consumer
finishes reading. A duplicate fd alone cannot prevent pool reuse.

For zero-copy encode, keep passing an `Arc<DmaBuf>` to `submit_dmabuf`.
Hold the producer lease through receipt of `Encoded::input`. At depth one,
receive in the same call to preserve latency. `set_bitrate` still applies
to the next submission.

## kodecs-vaapi 0.7 -> 0.8

Both codecs now separate submission from output. Start with
`encode::Config::new(codec, width, height, framerate, bitrate, gop)` and
`decode::Config::new()`. Both default to one frame of queueing. Set
`queue_depth` to a `NonZeroUsize` from 1 through 8 to trade latency and memory
for throughput. Before submitting when `is_full()` is true, receive output.
`try_receive` also returns `Ok(None)` while the oldest output is busy.

`encode::Config` is `#[non_exhaustive]` again. Construct it with `Config::new`
and set its public fields after construction. This supersedes the plain-struct
shape introduced by 0.4's #184 migration.

Replace `encode_nv12` with `submit_nv12` and `receive`. The encoder **appends**
one access unit per successful receipt. To reuse a vector for single frames,
clear it before each receive. At depth one the loop can be as simple as

```rust,no_run
# fn encode(encoder: &mut kodecs_vaapi::encode::Encoder, frames: &[Vec<u8>]) -> anyhow::Result<()> {
let mut bytes = Vec::new();
for nv12 in frames {
    encoder.submit_nv12(nv12, false)?;
    bytes.clear();
    let encoded = encoder.receive(&mut bytes)?.unwrap();
    println!("{} bytes, keyframe {}", bytes.len(), encoded.keyframe);
}
# Ok(())
# }
```

For DMA-BUF input pass an `Arc<DmaBuf>` to `submit_dmabuf`. Each encoder
returns its share in `Encoded::input`. Keep the producer lease and a share
until all readers finish, including on errors. Use `Arc::try_unwrap` on
the last share before recycling. The producer must finish writing before
submission and leave the pixels unchanged until the last reader finishes.

`Encoder::flush()?` waits for pending work. Drain the queued outputs with
`receive` until `None`. At depth one a failed P picture leaves the previous
reference usable and a failed IDR forces another IDR. At greater depths a
receive or flush failure discards the failed picture and all later submissions,
releases their input shares and forces a new IDR. After a failed flush, receive
any pictures that completed before the failure.

An output allocation failure is the exception. On `encode::Error::Allocation`,
`receive` leaves the output unchanged and keeps every picture and DMA-BUF
share queued. Retry `receive` with available storage before submitting again.

If `vaSyncSurface` reports an error, kodecs-vaapi asks the driver for the
surface status. `Ready` and `Skipped` confirm that DMA is idle, so the failed
picture is discarded and the session remains usable. A busy, unknown, or
unqueryable status poisons the session permanently: its subsequent calls fail,
and the caller must drop it and create a new one. The poisoned session retains
its VA surfaces, coded buffers, staging images, references, DMA-BUF shares, and
display handle so a driver that still has work in flight cannot observe a
destroyed resource. The same rule applies to the encoder, the decoder,
`Processor`, and `ImageMut::put`. A poisoned decoder reports the driver status
behind it as `DecodeErrorKind::Driver`.

A failed `vaRenderPicture` or `vaEndPicture` is recovered by rebuilding the
affected context before the next submission. Encoder recovery starts with an
IDR and rate-control reset. Decoder recovery keeps completed output and only
reuses references after they synchronize successfully. An encoder render or
end failure discards the failed picture and every picture that was already
pending, releases their input shares, and makes the next submission an IDR. A
caller can retry after these errors unless the session was poisoned. If the
rebuild itself fails, the session is closed the same way, but its pictures are
already idle, so dropping it releases everything.

The status query in `try_receive` is only a poll. A query error is returned
with the picture still queued, so retry with `receive` or
`receive_exported`.

`decode::Config` is non-exhaustive. Set `codec` and `device` after construction.
Optional `max_size` limits coded dimensions including padding. `max_level`
uses the stream's level identifier (51 for H.264 level 5.1, 153 for H.265).
Split Annex-B input into access units before calling `Decoder::submit`.
A second coded picture in one unit returns `DecodeErrorKind::Limit`.

Replace `decode` and `decode_exported` with `submit`, then `receive` or
`receive_exported` in display order. The decoder **replaces** the vector
with packed NV12 and returns `Decoded` metadata. One submission can release
several reordered pictures. Call `decoder.flush()` to release the reorder
tail, then receive until `None`. Resume at a random access point.

Match `DecodeError::kind` and inspect `std::error::Error::source` for details.
Earlier output remains queued after a submission error. An export failure
with kind `Surface` leaves the picture available for CPU download through
`receive`. A failed sync or download loses that picture.
A subsequent slice that refers to a picture known to have failed its sync
returns `MissingReference`. Pictures submitted before the failure was known
may already have used that reference. Resume at a random access point if
the decoder reports a corrupt picture.

## kodecs-vaapi 0.6 -> 0.7

`ExportedFrame::descriptor` is private, since moving it out let the decoder
reuse a surface still being shown. Read the layout through
`ExportedFrame::layers` and borrow each DMA-BUF from `ExportedFrame::objects`,
whose `modifier` was `drm_format_modifier`. For an API that takes ownership of a
descriptor, `ExportedObject::try_clone_fd` duplicates one: keep the frame until
nothing reads the duplicate.

```rust,no_run
# fn show(frame: &kodecs_vaapi::decode::ExportedFrame) -> std::io::Result<()> {
for object in frame.objects() {
    let owned = object.try_clone_fd()?;
    # drop(owned);
}
for layer in frame.layers() {
    println!("{:#010x}: {:?} {:?}", layer.drm_format, layer.offset, layer.pitch);
}
# Ok(())
# }
```

`Decoder::flush` returns `DecodeError` instead of `anyhow::Error`. When a picture
does not download, `Decoder::decode` and `Decoder::flush` lose that one alone and
return the others in `DecodeError::frames`. `DecodeError` now displays as
"decode the stream".

An access unit with no Annex-B start code, such as length-prefixed input, is a
`DecodeError` instead of a logged warning and no pictures.

`encode::Encoder::new` refuses a `framerate` above 65535.

`encode::Config::bitrate` and `Encoder::set_bitrate` take a `NonZeroU32`, and
`set_bitrate` no longer returns a `Result`.

`Encoder::encode_nv12` and `Encoder::encode_dmabuf` return an `encode::Encoded`:
the bytes are its `data`, and `keyframe` replaces scanning them for one.

`Encoder::encode_dmabuf` and `vpp::Processor::resize` fail with
`kodecs_vaapi::Error` instead of `anyhow::Error`, which `?` still converts to.
Only `Error::Refused` is about the buffer's format, modifier, and layout: pass
the frame another way, and expect the same of the next like it.

```rust,no_run
# use kodecs_vaapi::{dmabuf::DmaBuf, encode::{Encoded, Encoder}, Error};
# fn encode(encoder: &mut Encoder, buffer: DmaBuf, nv12: &[u8]) -> anyhow::Result<Encoded> {
let encoded = match encoder.encode_dmabuf(buffer, false) {
    Err(Error::Refused(_)) => encoder.encode_nv12(nv12, false)?,
    encoded => encoded?,
};
# Ok(encoded)
# }
```

`decode::probe` takes an optional H.264 `profile_idc` or H.265
`general_profile_idc`. Pass `None` for the old check, or the stream's to learn
whether the driver decodes that profile. High 10, High 4:2:2, and Main 10 fail,
since `Decoder` takes only 8-bit 4:2:0.

`Image` is private; read a picture back with `ExportedFrame::download`.
`Processor::with_display` is gone: open a processor with `Processor::new`, and
create the surfaces it blits on `Processor::display`. `Processor::retile` is gone
too: `Processor::import` the buffer, then `Processor::blit` it into a surface
created at the same size and format.

## kodecs-vaapi 0.5 -> 0.6

`Codec` is now non-exhaustive. Add a wildcard arm to matches and handle
`Codec::Av1` for encoding. AV1 output uses low-overhead OBUs. The decoder
still accepts only H.264 and H.265.

Set `encode::Config::qp` to `None` to use the codec default or wrap an
existing explicit range in `Some(range)`. H.264 and H.265 keep the
`24..=51` default. AV1 uses qindices on a 0 to 255 scale, with a `32..=255` default calibrated to VMAF 95 on radeonsi. Intel iHD is unverified at 32, so callers may override it with `Some(...)`.

## kodecs-vaapi 0.4 -> 0.5

`OpenDrmDisplayError::LibvaUnavailable` holds a `kodecs_vaapi::LoadError`
instead of a `&'static str`. Format it with `Display` as before; it names the
library or symbol that failed to load.

`Decoder::decode` returns `DecodeError` instead of `anyhow::Error`, and
`DecodeExportedError::Decode` holds a `DecodeError<ExportedFrame>`. Both still
convert to `anyhow::Error` with `?`. A failed access unit no longer leaves the
pictures that came due before it queued for the next call: they are in
`DecodeError::frames`, so a caller that wants every picture takes them from the
error instead of waiting for the next call to return them. Ignoring the error
drops them; propagating it with `?` moves them into the `anyhow::Error`, which
holds them, exported surfaces included, until it is dropped. This includes the
pictures an export failure left queued for the next `Decoder::decode` when that
call fails. When `Decoder::decode_exported` fails both to decode the access unit
and to export the pictures already due, it now returns
`DecodeExportedError::Export` and logs the decode error, where it used to return
`DecodeExportedError::Decode`.
`DecodeError` displays as "decode the access unit" with `DecodeError::error` as
its source; print it with `{:#}`, before or after `?`, to see why.

```rust,no_run
# fn run(decoder: &mut kodecs_vaapi::decode::Decoder, unit: &[u8]) {
let frames = match decoder.decode(unit, 0) {
    Ok(frames) => frames,
    Err(err) => {
        eprintln!("dropped an access unit: {}", err.error);
        err.frames
    }
};
# drop(frames);
# }
```

`Surface` no longer implements `AsMut<D>`. Read the descriptor through
`AsRef`; a surface's descriptor cannot change while the surface lives, so build
a new surface to import different memory.

## kodecs-vaapi 0.3 -> 0.4

`encode::Config` is a plain struct again, without `Config::new`. Name every
field; these values are what `Config::new` filled in:

```rust,no_run
use std::num::NonZeroU32;

use kodecs_vaapi::encode::{Config, DEFAULT_MIN_QP, MAX_QP};
use kodecs_vaapi::{Codec, Color};

let config = Config {
    codec: Codec::H264,
    width: 1280,
    height: 720,
    framerate: 30,
    bitrate: 2_000_000,
    gop: NonZeroU32::new(60).unwrap(),
    qp: DEFAULT_MIN_QP..=MAX_QP,
    device: None,
    color: Color::infer(720),
};
```

`Display` is a cheap-clone handle, so drop `Arc` wherever it named one:
`Display::open_drm_display` returns a `Display`, pass `&display` to
`encode::probe` and `DmaBuf::import`, and `display.clone()` to
`vpp::Processor::with_display`.

`Decoder::decode_exported` returns `DecodeExportedError` and `flush_exported`
returns `ExportError`; both convert to `anyhow::Error` with `?`. A driver that
cannot export shows up as `ExportError::ExportPrime` or
`ExportError::UnexpectedFourcc`; `DecodeExportedError::Decode`, and `ExportError::Sync` with
`VA_STATUS_ERROR_DECODING_ERROR`, are the stream failing to decode. After an
export failure the batch is still queued, less a picture that failed to
decode: switch to
`Decoder::decode` or `Decoder::flush`, and its first call downloads those
pictures ahead of its own.

`Display::ptr_eq` replaces `Arc::ptr_eq` for checking that two displays are
the same one.

## kodecs-vaapi 0.2 -> 0.3

`encode::Config` is `#[non_exhaustive]`, so struct literals and struct
update syntax no longer compile outside the crate. Build it with
`Config::new(width, height, framerate, bitrate, gop)`, which picks H.264,
the first render node that encodes it, `Color::infer(height)`, and the
default QP range, then assign the fields you change:

```rust,no_run
use std::num::NonZeroU32;

use kodecs_vaapi::Codec;
use kodecs_vaapi::encode::{Config, DEFAULT_MIN_QP};

let mut config = Config::new(1280, 720, 30, 2_000_000, NonZeroU32::new(60).unwrap());
config.codec = Codec::H265;
config.qp = DEFAULT_MIN_QP..=34;
```

## From moq-vaapi

Depend on `kodecs-vaapi` and change imports to `kodecs_vaapi`, then follow
each section above from the bottom up. Version 0.8 restores
`encode::Config::new` with a codec argument.
