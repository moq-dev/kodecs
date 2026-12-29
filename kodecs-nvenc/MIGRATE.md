# Migrating kodecs-nvenc

How to update your code for each breaking change, newest first.

## kodecs-nvenc 0.8 -> 0.9

The raw `sys` and dynamically loaded `cuvid` modules are private. Use `encode::load()` or
`decode::load()` to probe the corresponding driver. CUDA and NVDEC statuses are available as
`cuda::Status` and `cuda::UnknownStatus` through the public CUDA error surface.

`decode::Config` no longer has `chroma` or `bit_depth`. NVDEC output is always 8-bit NV12, and a
sequence using another format returns `decode::Error::Unsupported`.

Configuration values validate at construction. `Framerate` and rate bitrates and buffers take
`NonZeroU32`. `Rate::Quality::level` is a `QualityLevel` in `1..=51`. Construct QP bounds with
`Qp::new(min, max)`, which validates `1..=51` and their order, and read them with `Qp::min()` and
`Qp::max()`. `Encoder::set_bitrate` takes `NonZeroU32`.

`cuda::Pinned::new` takes a `cuda::Size` and allocates its exact packed NV12 size. The pinned
allocation can be queried with `Pinned::size()`, and copies reject a pinned allocation made for a
different picture size.


## kodecs-nvenc 0.7 -> 0.8

Replace `Encoder::try_receive` with `encoder.receive(&mut out)?`. It waits for the oldest
submitted picture and returns `None` only when the queue is empty. If your event loop cannot
block, open and use the encoder on a dedicated thread.

To pipeline pictures, set `encode::Config::queue_depth` above one. When `encoder.is_full()`
is true, receive one picture before submitting the next. After the last submission, call
`receive` until it returns `None`. You can also call `flush` to wait for all queued pictures
at once. They stay queued until you receive them. Receiving only when the queue is full
holds completed pictures until later submissions, so latency-sensitive callers should receive sooner
or use a smaller queue depth.

Polling depended on undocumented driver status values on Linux. Queued sessions now leave
sub-frame writes disabled so the driver can split H.265 pictures across NVENC engines.

## kodecs-nvenc 0.6 -> 0.7

`Encoder::submit` and `Encoder::receive` replace `Encoder::encode`. `submit` starts a picture and
returns; `receive` waits for the oldest one and appends its bytes to a vector you keep. Share each
input as an `Arc<cuda::Buffer>`, which comes back once the driver is done with it.

```rust
let mut input = cuda::Buffer::new(&cuda, size)?;
let mut access_unit = Vec::new();
for nv12 in &frames {
    input.upload(nv12)?;
    encoder.submit(Arc::new(input), Force::None)?;
    access_unit.clear(); // `receive` appends
    let encoded = encoder.receive(&mut access_unit)?.expect("a picture was submitted");
    send(&access_unit, encoded.keyframe);
    input = Arc::into_inner(encoded.input).expect("nothing else shares it");
}
```

| 0.6 | 0.7 |
| --- | --- |
| `encoder.encode(&buffer, force)?` | `encoder.submit(buffer, force)?`, then `encoder.receive(&mut out)?` |
| `Encoded::data` | The vector given to `receive`. `Encoded::input` is the buffer |
| `buffer.address()` | `buffer.address()?`, which waits for any copy into the buffer |
| `let nv12 = buffer.download()?` | `buffer.download(&mut nv12)?`, which replaces what the vector held |

`encode::Config::queue_depth` pictures can be submitted before the first is received, one unless set.
With a deeper queue:

- `submit` returns `Error::QueueFull` until a picture is received. Any error from `submit` drops the
  `Arc` it was given and forgets the `Force`, so keep a clone to try again, or check
  `Encoder::is_full` first.
- In 0.7, `try_receive` polls for the oldest picture on GPUs that support it. This method
  was removed in 0.8.
- A buffer still in the queue cannot be submitted again.
- `Error::Ended` loses every picture that had not finished, and retires their inputs. Unlike
  `kodecs-vaapi`, which recovers with a new IDR picture, this needs a new encoder.

`decode::Config::queue_depth` lets NVDEC decode that many pictures ahead of their copies out. At any
depth, `Decoder::receive` may return a picture whose copy is still running. Everything that uses the
buffer waits for it, so a copy that fails is reported there, by `address`, `download`, or
`Encoder::submit`, and retires the buffer.

`cuda::Pinned`, with `Buffer::upload_pinned` and `Buffer::download_pinned`, copies through page-locked
memory without waiting. Its `as_slice` and `as_mut_slice` wait for the copy, and return its error.

## kodecs-nvenc 0.5 -> 0.6

One call encodes a picture, and plain options replace the driver structs. The `safe`
module and everything in it is gone, except `EncodeError`, `ErrorKind`, and `LoadError`
at the crate root. The new types are in `encode`.

```rust
let cuda = cuda::open(0)?;
let rate = Rate::Constant { bitrate, buffer };
let size = cuda::Size::new(1280, 720);
let mut config = Config::new(Codec::H264(Profile::High), size, Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()), rate, Color::BT709);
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
