# Migrating kodecs-rtmp

## kodecs-rtmp 0.1 -> 0.2

### Caller-supplied session time

Record a monotonic time origin when you create each session. Pass the elapsed
`std::time::Duration` from that origin as the final argument on the calls below.
The origin corresponds to `Duration::ZERO`, which is the timestamp of the
initial packets from `ServerSession::new`. Elapsed time must never decrease
between calls on the same session. RTMP chunk headers encode wrapping deltas
from the previous header timestamp. The session converts elapsed time to whole
milliseconds modulo 2^32.

| Session | Calls with the new final argument |
| --- | --- |
| `ClientSession` | `handle_input(bytes, elapsed)`, `request_connection(app_name, elapsed)`, `request_playback(stream_key, elapsed)`, `request_publishing(stream_key, publish_type, elapsed)`, `stop_playback(elapsed)`, `stop_publishing(elapsed)`, `send_ping_request(elapsed)`, `publish_metadata(metadata, elapsed)` |
| `ServerSession` | `handle_input(bytes, elapsed)`, `accept_request(request_id, elapsed)`, `reject_request(request_id, code, description, elapsed)`, `send_metadata(stream_id, metadata, elapsed)`, `send_ping_request(elapsed)`, `finish_playing(stream_id, elapsed)` |

When feeding a received ping into `handle_input`, pass the local session's
elapsed time. The reply uses that time for the RTMP header and echoes the
peer's timestamp in the ping payload. The client's initial Set Chunk Size
packet still uses timestamp zero.

Media and raw data methods that take an `RtmpTimestamp` still use the timestamp
you pass them. The crate has removed its `kio` dependency. Applications that
use simulated time can pass elapsed durations from their own clock, including
`kio::clock` if they already use it.

### Server capabilities on connection acceptance

Update matches on the former unit variant
`ClientSessionEvent::ConnectionRequestAccepted` to use
`ClientSessionEvent::ConnectionRequestAccepted { .. }` if you only need to know
that the server accepted the connection. To choose a rendition for publishing,
bind `video_fourccs` and `audio_fourccs` in the match arm. Both fields are
`Option<FourCcSupport>`.

- `None` means the server advertised no capabilities for that media kind. Use
  your classic RTMP fallback.
- `Some(support)` is an explicit allow-list of codecs the server can decode or
  forward. If `support.any` is true, the server advertised a wildcard.
  Otherwise, check `support.fourccs`. An empty list without a wildcard allows
  no codecs of that kind.

The video info map takes precedence over the legacy `fourCcList`. The audio
capabilities come only from the audio info map. The `caps_ex` field contains
the server's Enhanced RTMP bitmask and defaults to zero.

### Connect app is verbatim

`ServerSessionEvent::ConnectionRequested::app_name` no longer drops a trailing
`/`: `rtmp://host/demo//cam` connects with app `demo/`, as FFmpeg and librtmp
split it. Every event that carries `app_name` reports the same string. A server
can now refuse the alias, or strip one trailing `/` itself in the connect handler
and wherever it compares or keys on `app_name` in any event:

```rust
let app = app_name.strip_suffix('/').unwrap_or(&app_name);
```

### Timestamp ordering

Replace ordering operators and trait-based comparisons on `RtmpTimestamp`
with `left.cmp_adjacent(right)` for timestamps known to be within
2<sup>31</sup> - 1 milliseconds of each other. Wrap a raw operand with
`RtmpTimestamp::new(raw)`. For example, replace `left < right` with a match
that handles `Some(Ordering::Less)`, the other orderings, and `None` for an
ambiguous half-cycle separation (0x8000_0000 milliseconds).

For chronological sorting across a wider span, reconstruct a linear
timeline using stream context. For numeric ordering of the encoded
values, sort by `timestamp.value`.

### Typed user-control events

Import `kodecs_rtmp::messages::UserControlEvent` in place of
`UserControlEventType`. Construct `RtmpMessage::UserControl(event)` with the
fields required by that event, and match on the inner variant to read them.

```rust
use kodecs_rtmp::messages::{RtmpMessage, UserControlEvent};
use kodecs_rtmp::time::RtmpTimestamp;

let message = RtmpMessage::UserControl(UserControlEvent::PingRequest(RtmpTimestamp::new(0)));
if let RtmpMessage::UserControl(UserControlEvent::PingRequest(timestamp)) = message {
    assert_eq!(timestamp.value, 0);
}
```

`StreamBegin`, `StreamEof`, `StreamDry`, `StreamIsRecorded`, `BufferEmpty`, and
`BufferReady` each take a stream ID. `SetBufferLength { stream_id, buffer_length }`
takes the stream ID and the buffer length in milliseconds. `PingRequest` and
`PingResponse` each take an `RtmpTimestamp`. Explicit zero values are valid and
the wire encoding is unchanged.

### Client setup and publishing

Construct the session with `let mut client = ClientSession::new(config);`.
Start with an empty outbound queue and enqueue the result of
`request_connection` when ready to connect. The handshake's
`generate_outbound_p0_and_p1()` returns the bytes directly. Remove the
`?` or `.unwrap()` on both calls.

Use `sessions::PublishMode::{Live, Record, Append}` in place of the matching
`PublishRequestType` variants when calling `request_publishing`.

### Events, errors, and AMF0 values

Remove match arms for the following variants. Accepting or rejecting an unknown
request ID returns `ServerSessionError::InvalidRequestId`.

| Type | Removed variants |
| --- | --- |
| `ServerSessionEvent` | `ClientChunkSizeChanged`, `ReleaseStreamRequested` |
| `ServerSessionError` | `InvalidOutstandingRequest` |
| `HandshakeError` | `NonZeroedTimeInPacket1`, `IncorrectPeerTime`, `IncorrectRandomData`, `InvalidP2Packet`, `Io` |
| `Amf0SerializationError` | `BufferWriteError` |
| `MessageSerializationError`, `ChunkSerializationError`, `ChunkDeserializationError` | `Io` |

Both session errors now wrap chunk and message failures in `sessions::CodecError`.
For example, change `ServerSessionError::MessageDeserializationError(e)` to
`ServerSessionError::Codec(CodecError::MessageDecode(e))`. Use
`ClientSessionError::Codec` for the same match on a client. The inner errors
keep their original types.

| Former session variant | Inner `CodecError` variant |
| --- | --- |
| `ChunkDeserializationError` | `ChunkDecode` |
| `ChunkSerializationError` | `ChunkEncode` |
| `MessageDeserializationError` | `MessageDecode` |
| `MessageSerializationError` | `MessageEncode` |

If you propagate a chunk or message error directly into a session error with
`?`, convert it to the shared error first with `.map_err(CodecError::from)?`.

Match owned `Amf0Value` variants directly to extract numbers, booleans,
strings, and object properties. For received messages, `MessagePayload::amf0`
returns borrowed values with the corresponding getters.
