# Migrating kodecs-nvenc

How to update your code for each breaking change, newest first.

## kodecs-nvenc 0.6 -> 0.7

Encoding is a bounded FIFO ring. Set `Config::queue_depth` to the number of
frames to overlap, or keep its default of one for live latency. Pass an
`Arc<cuda::Buffer>` to `Encoder::submit`, then receive the bitstream into a
reusable vector. `receive` waits for the oldest frame, while `try_receive`
returns `None` when it is not ready. Both return the exact input `Arc` so a
caller can recycle it without a device-to-device copy.

```rust
let mut encoded_bytes = Vec::new();
encoder.submit(input.clone(), Force::None)?;
let (encoded, input) = encoder.receive(&mut encoded_bytes)?;
println!("{} bytes, keyframe: {}", encoded_bytes.len(), encoded.keyframe);
drop(input);
encoder.flush()?;
```

`Decoder::Config` has the same `queue_depth` bound for NVDEC output surfaces.
`cuda::Buffer::download` now writes into a caller-owned `&mut Vec<u8>`, and
`cuda::Pinned` plus `upload_pinned` and `download_pinned` provide reusable
page-locked staging allocations for CPU transfers.

`cuda::Buffer::address` now returns `Result<u64, cuda::Error>` and waits for any
pending NVDEC or staging transfer before exposing the device pointer. The
fallible `cuda::Pinned::as_slice` and `as_mut_slice` accessors likewise wait for
their pending transfer and return `cuda::Error` instead of panicking when a
transfer failed or the allocation was retired.

## kodecs-nvenc 0.5 -> 0.6

One call encodes a picture, and plain options replace the driver structs. The `safe`
module and everything in it is gone, except `EncodeError`, `ErrorKind`, and `LoadError`
at the crate root. The new types are in `encode`.

```rust
let cuda = cuda::open(0)?;
let rate = Rate::Constant { bitrate, buffer };
let size = cuda::Size::new(1280, 720);
let mut config = Config::new(Codec::H264(Profile::High), size, Framerate::new(30, 1), rate, Color::BT709);
config.preset = Preset::P1;
let mut encoder = Encoder::open(&cuda, &config)?;
let encoded = encoder.encode(&input, Force::Idr)?; // `data` and `keyframe`
encoder.set_bitrate(bitrate / 2)?;
```

| 0.5 | 0.6 |
| --- | --- |
| `Encoder::load`, `Encoder::initialize_with_cuda` | `Encoder::open` with a context from `cuda::open`. Both return an error without the driver |
| `Encoder::get_preset_config`, `EncoderInitParams`, `Encoder::start_session` | `Config`, given to `Encoder::open` |
| `NV_ENC_CONFIG::profileGUID` | `Codec::H264(Profile)`. H.265 is always Main |
| `rcParams` with CBR, or VBR and a `targetQuality` | `Rate::Constant` or `Rate::Quality`. `buffer` is `vbvBufferSize`, in bits |
| `rcParams.minQP`, `rcParams.maxQP` | `Config::qp` |
| `gopLength`, `idrPeriod` | `Config::gop`. `None` is `NVENC_INFINITE_GOPLENGTH` |
| `enable_picture_type_decision`, `repeatSPSPPS` | Always on |
| The tuning info | Always `NV_ENC_TUNING_INFO_LOW_LATENCY` |
| The VUI's color fields | `Config::color`, which `Config::new` requires. `Color::infer` guesses from the height when you don't know |
| `Session::create_input_buffer`, `Buffer`, `BufferLock` | `cuda::Buffer::new`, then `cuda::Buffer::upload` with packed NV12 |
| `Session::register_generic_resource`, `RegisteredResource::map` | `Encoder::encode`, with a `cuda::Buffer` from a `Decoder` or `cuda::Buffer::from_raw` |
| `Session::create_output_bitstream`, `Bitstream` | Gone. The encoder has its own |
| `Session::encode_picture`, `Submission::finish` | `Encoder::encode` |
| `NV_ENC_PIC_FLAG_FORCEIDR` | `Force::Idr` |
| `NV_ENC_PIC_TYPE_IDR` | `Encoded::keyframe` |
| `Session::reconfigure` | `Encoder::set_bitrate`. The bitrate is a `u32`, and zero is an error |
| `Session::end_of_stream` | Drop the `Encoder` |
| `Ok(None)` from `encode_picture` | `Error::Ended`, as for any failure once the driver has the picture. Open a new encoder |

A size below the smallest the GPU encodes is `Error::BelowMinimum`, which holds that
minimum. An odd size is `Error::Invalid` first, though, and a size with one side over
the maximum is `Error::Unsupported`, even when the other is below the minimum.

An encoder keeps the memory of a `cuda::Buffer` registered until an encode after the
last buffer using that memory drops, or until its own drop. Reuse a few buffers, and
expect the `owner` given to `cuda::Buffer::from_raw` to live that long.

An encode that ends the encoder also retires its input, since the driver may still be
reading it. Copying or encoding that buffer again is an error, and its memory is never
freed or reused, so its `owner` never drops, even once the encoder has. Don't touch the
memory yourself either. An `owner` also never drops if the driver fails to unregister
its memory.

AV1, other pixel formats, other rate-control modes, and inputs that are not CUDA memory
need the raw bindings in `sys`.

Every enum in `sys::cuviddec` and `sys::nvcuvid`, such as `cudaVideoCodec`,
`cudaVideoChromaFormat`, and `CUvideopacketflags`, is an integer newtype with an
associated constant per value, not a Rust enum. Paths such as
`cudaVideoCodec::cudaVideoCodec_H264` still work, but `use` cannot import the
constants. Replace `value as c_ulong` with `c_ulong::from(value.0)`, and add a
wildcard arm to exhaustive matches.

```rust
flags: c_ulong::from(CUvideopacketflags::CUVID_PKT_ENDOFSTREAM.0),
```

`cuvid::Api` has a new field, `reconfigure_decoder`. Code that builds an `Api` of its own, such as a
test's mock, must set it. Code that decodes through the raw table can move to `decode::Decoder`:

```rust
let mut decoder = Decoder::open(&cuda::open(0)?, &Config::new(Codec::H264))?;
decoder.decode(access_unit, timestamp)?;
while let Some(picture) = decoder.receive() {
    let mut nv12 = Vec::new();
    picture.buffer.download(&mut nv12)?; // or `encoder.encode(&picture.buffer, Force::None)?`
}
```

## kodecs-nvenc 0.4 -> 0.5

`Session::encode_picture` returns `Result<Option<Submission<I>>, Rejected<I>>`.
`Ok(None)` means the driver accepted the picture but needs more input before
it produces output. That output is lost, the session refuses every later
picture with `ErrorKind::InvalidCall`, and keeps both buffers until end of
stream, so restart the stream in a new session. Sessions refuse lookahead and
B-frames, so a low-latency session should never see it.

A `MappedResource<T>` is an encoder input only when `T: 'static`, because a
session holding it for more input keeps a type-erased share of its
registration, releasing the owner itself if the `RegisteredResource` drops
first. Markers that own their allocation already are; a borrowing marker must
own (or `Rc`/`Arc`) what it borrowed instead.

```rust
let Some(submission) = session.encode_picture(input, output, params)? else {
    return Err("the driver held a frame".into());
};
```

`BufferLock::write_rows` is safe and returns `Result<(), EncodeError>`. Drop the
`unsafe` block and handle `ErrorKind::InvalidParam`, which it returns, writing
nothing, when the rows would end past the locked picture or `src` is shorter
than `rows * row_bytes`.

Every `sys::nvEncodeAPI` enum, such as `NVENCSTATUS`, `NV_ENC_BUFFER_FORMAT`,
`NV_ENC_TUNING_INFO`, `NV_ENC_PIC_TYPE`, and `NV_ENC_PARAMS_RC_MODE`, is a newtype
over `u32` with an associated constant per value, not a Rust enum. Paths such as
`NVENCSTATUS::NV_ENC_SUCCESS` still work, but `use` cannot import the
constants; replace `value as u32` with `value.0`, and add a wildcard arm to
exhaustive matches.

## kodecs-nvenc 0.3 -> 0.4

`Session` is `Session<S>`, where `S` is `Active` (the default, so `Session` still
names it) or `Ended`. Import `Active`, `Ended`, and `SessionState` from `safe` if
you name a state.

`Session::end_of_stream` consumes the session. It returns `Session<Ended>` once
the end-of-stream picture is sent, or `(EncodeError, Session<Active>)` to retry
or drop. Keep the `Session<Ended>` until you have finished every `Submission`
and dropped every buffer, then drop it. Calls that the old session rejected with
`ErrorKind::InvalidCall` after end of stream, `encode_picture` and a second
`end_of_stream` among them, no longer compile.

```rust
let ended = session.end_of_stream().map_err(|(error, _session)| error)?;
```

Dropping an active session still sends end of stream.

## kodecs-nvenc 0.2 -> 0.3

`Session::register_generic_resource` takes the allocation's luma row count as a
fifth argument, `allocation_height`. Pass the height the allocation was made
with, not the encoded height: a CUDA decoder may allocate 1088 rows for a
1080-row picture, and NVENC finds the NV12 chroma plane from this value. Pass
the encoded height the session was started with when the allocation matches
the picture. Heights below the encoded height return `ErrorKind::InvalidParam`.

## kodecs-nvenc 0.1 -> 0.2

The function pointers in `cuvid::Api` return `cuvid::Status`. Convert each
return value with `CUresult::try_from(status)?` before using cudarc's `.result()`
or matching on CUDA status variants. Handle `cuvid::UnknownStatus` as an error.
Its `0` field holds the driver code.

```rust
let status = unsafe { (api.parse_video_data)(parser, &mut packet) };
let result = cudarc::driver::sys::CUresult::try_from(status)?;
result.result()?;
```

- Destructure `submission.finish()?` as `(bytes, picture_type, input, output)`.
  Use `NV_ENC_PIC_TYPE_IDR` to identify an IDR frame. The bitstream lock no
  longer exposes the picture type, frame index, timestamp, or duration.
- Use blocking `lock()` on input and output buffers. Write input planes with
  `BufferLock::write_rows` using the stride from `pitch()`.
- Register CUDA device pointers with `Session::register_generic_resource`,
  passing the allocation owner, `NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR`,
  the device address, and the row stride in bytes. Keep CUDA writes synchronized
  with mapping and encoding.
- Query preset configuration before calling `start_session`. The safe wrapper
  no longer exposes `Session::get_encoder`, codec/preset/profile GUID and
  input-format enumeration, or the display aspect ratio setter.
- `EncoderInput::encoder` now borrows an `Rc<Encoder>`. Create and use the
  session on one thread.
- Handle `LoadError` from `cuvid::Api::get`. Raw NVENC callers should match
  `NVENCSTATUS` themselves. Its result helpers and conversion to `ErrorKind`
  have been removed from the public API.
- For raw resource registration or EOS pictures, initialize the SDK struct
  fields directly, including the struct version and the EOS flag where applicable.

## moq-nvenc 0.1 -> kodecs-nvenc 0.1

`moq-nvenc` 0.1.2 is now `kodecs-nvenc` 0.1.0. Replace the dependency
(`moq-nvenc = "0.1"` becomes `kodecs-nvenc = "0.1"`) and the paths (`moq_nvenc::`
becomes `kodecs_nvenc::`), then:

- Create a `Session` on the thread that uses it: `Buffer`, `Bitstream`, and
  `RegisteredResource` are no longer `Send`.
- Call `Session::register_cuda_resource` in an `unsafe` block. Supply the row
  stride in bytes as `pitch`, a multiple of four, and verify that the
  allocation covers all planes of the session's format. Keep writes to the
  allocation outside the lifetime of each mapping.
- Call `Session::encode_picture` and `Session::end_of_stream` through
  `&mut Session`. On failure, `encode_picture` returns `Rejected`, which hands
  back the input and output buffers.
- After synchronizing writes to the input on any non-default CUDA stream, call
  `RegisteredResource::map` for each encode. Pass the returned `MappedResource`
  to `Session::encode_picture`. On success, `Submission::finish` returns the
  bitstream bytes and the input and output handles. Unmap the returned input
  before writing to the allocation again.
