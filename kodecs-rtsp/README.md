# kodecs-rtsp

`kodecs-rtsp` is a bounded, networking-agnostic RTSP 1.0 client. Drive
`DESCRIBE`, TCP-interleaved `SETUP`, `PLAY`, keepalive, and `TEARDOWN` with
caller-owned bytes and time. Reads can split anywhere, including between an
interleaved `$` frame and an RTSP response. A frame that a camera writes into
the middle of a response head is recognized by its negotiated channel, while a
response body is opaque for its whole `Content-Length`. The session never opens
a socket, follows a redirect, or sends credentials to a host selected by SDP.

The session SDP parser extracts H.264, H.265, MPEG-4 AAC, and Opus parameters.
Each stream uses its first supported payload type. Media with no supported one,
or without the parameters it needs, stays visible in [`Stream`] so a caller can
report it, and never fails the other streams.

The client supports Basic and RFC 7616 Digest authentication, including MD5,
SHA-256, qop=auth, and RFC 2617's no-qop form. It retries a stale Digest nonce
once. On `OPTIONS` and `TEARDOWN`, a new nonce can trigger that retry even
when the camera omits `stale=true`.

Any Digest offer rules out Basic, even if the client cannot use the offered
algorithm or qop. An attacker on the path could still offer only Basic, so
provide a TLS connection on untrusted networks. The driver requires `rtsp://`
for the request URL and absolute SDP controls. It does not support `rtsps://`.

`Credentials` and typed protocol errors redact secrets in `Debug`, and URLs in
events print only their scheme and authority. Transmitted request bytes are plain `Bytes`,
and callers must avoid logging them because they can contain an `Authorization`
header.

Choose one monotonic origin, such as `let start = std::time::Instant::now();`.
Pass `Instant::from_elapsed(start.elapsed())` to `Session::transmit` and
`Session::receive`. Schedule the next transmit at `start + deadline.as_elapsed()`
when `Session::deadline()` returns a deadline. A backward clock step is clamped
until the clock catches up.

## Receiving media

Create one `Depacketizer` for each `Event::Setup` track. The session maps
interleaved channels, so handle `Event::Rtp` and `Event::Rtcp` directly. Pass
the caller's receive time to `rtp`. Process `Batch::report` before its frames,
and process every sender report returned by `rtcp`. Both events use the original
SDP stream index, including any skipped entries.

For standalone SDP, `Stream::track()` returns `None` for unsupported streams.
Read the negotiated parameters through accessors such as `stream.codec()` and
`stream.clock_rate()`.

```rust
use kodecs_rtsp::{Depacketizer, Error, Track};
use std::num::NonZeroUsize;

fn receiver(track: &Track, frame_budget: NonZeroUsize) -> Result<Depacketizer<std::time::Instant>, Error> {
    Depacketizer::new(track, frame_budget)
}
# let description = kodecs_rtsp::Description::parse("rtsp://cam/live",
#     b"v=0\nm=audio 0 RTP/AVP 96\na=rtpmap:96 opus/48000/2\n")?;
# let track = description.streams[0].track().unwrap();
# let mut receiver = receiver(&track, NonZeroUsize::new(65535).unwrap())?;
# let packet = &[128,96,0,1,0,0,0,1,0,0,0,1,248,255,254];
# let received = std::time::Instant::now();
for frame in receiver.rtp(received, packet)?.frames {
    // An unmarked video picture can finish on the following packet.
    assert!(frame.received <= received);
#   assert_eq!(frame.received, received);
    // Use frame.timestamp in the stream's clock and frame.loss for recovery.
}
# Ok::<(), Error>(())
```

Each track has one selected SSRC. Other payload types count toward
`ignored()`. On that SSRC they consume sequence numbers. The receiver assumes
ordered TCP delivery, ignores repeats of the last sequence number, rejects
backwards jumps by the 16-bit half-range rule and counts forward gaps on the
next output. A gap inside an unfinished picture or audio fragment discards it.
The receiver also discards a picture that starts on a continuation slice.
A gap between pictures might hide a parameter update. Treat a loss-marked
picture as suspect and wait for a clean random access point if required.

Time zero is the first selected RTP timestamp. Each step is the nearest signed
32-bit displacement from the last packet, including B-frame steps and jumps.
A sender report pairs its unmodified Q32.32 NTP clock with an extended RTP
timestamp without moving that timeline. Before the first packet, the latest
report is held until the sender and origin are known.

- H.264 single NAL, STAP-A and FU-A and H.265 single NAL, AP and FU yield
  Annex-B pictures delimited by markers or timestamp changes. H.264 uses the
  same receiver for modes 0 and 1 (RFC 6184 §7.1), including when a camera
  omits the mode or sends fragments despite declaring single NAL mode.
  Parameter sets stay in place and are also returned as owned bytes in wire order.
  Random access means AVC IDR or zero-count recovery SEI, or HEVC BLA, IDR or
  CRA. The first slice must start the picture (no arbitrary slice order).
  Embedded H.264 Annex-B start codes are split and validated as separate NALs.
  Single-fragment FUs are accepted. Empty FUs add no payload bytes while their
  Start, End and marker semantics remain in force. The first fragment's
  reconstructed header is retained.
- MPEG-4 generic AAC-hbr and AAC-lbr support multiple access units.
  Only AAC-hbr permits fragments.
  `Codec::Aac` supplies the AudioSpecificConfig. Frames carry 1024 or 960 samples
  for Main, LC, SSR or LTP with an indexed sampling rate matching the RTP clock.
- Opus passes through one packet per payload with its duration at 48 kHz.
  Interleaved codec modes are skipped during SDP selection.

The caller limits each assembled access unit in bytes, including start codes.
Packet input is limited by the RTSP interleaved length field. Metadata scales
with the number of NAL units in a picture or audio headers in a packet. No
reorder queue or clock history grows with session length. Discard the receiver
on error. Subsequent calls to both `rtp` and `rtcp` return `Error::State`.

[Migration notes](MIGRATE.md) cover each breaking release.

## Verification

Rattle proves termination and panic freedom for the native MIR, including
the session driver, SDP, media routing, Base64, MD5 and SHA-256. Tests compare
the generated code against published vectors and Rust implementations.
The Rust adapter wipes owned credentials, joined and padded messages, the
SHA-256 schedule, chaining state and digest buffers on drop. Scalar compiler
temporaries and plain request bytes returned to the caller remain outside this
guarantee. Peer-controlled
headers, body lengths, stream count, parameter sets, and staging bytes all have explicit
limits. `mir/` records are checked in so the packed crate materializes generated
Rust and builds offline without `snek`.
