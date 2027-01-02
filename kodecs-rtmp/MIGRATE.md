# Migrating kodecs-rtmp

## kodecs-rtmp 0.7 -> 0.8

Replace `Io::outgoing()` with `Io::outgoing_slices`. It borrows the next batch of
headers and payloads in wire order. Use `Io::outgoing_len()` for backpressure.
Passing a clone of one `Bytes` to several players shares its storage until each
player sends or drops the frame.

```rust
use std::io::{ErrorKind, IoSlice, Write};

while io.outgoing_len() != 0 {
    let mut slices = [IoSlice::new(&[]); 16];
    let n = io.outgoing_slices(&mut slices);
    match stream.write_vectored(&slices[..n]) {
        Ok(0) => return Err(ErrorKind::WriteZero.into()),
        Ok(written) => io.sent(written),
        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
        Err(e) => return Err(e),
    }
}
```

Report only bytes actually written, including short writes inside a slice. A
nonblocking driver can drop the slices on `WouldBlock` and ask for them again
when writable. With a scalar writer, write just the first slice each time.

Each chunk uses a header slice and a payload slice. At the roles’ 4096-byte
chunk size, the example’s 16 slices carry up to 32 KiB of media per call.
Use a larger array where the writer supports it. For example, 128 slices
can cover a 256 KiB frame in one call. Queued slices pin their backing
allocations. A received frame owns its payload with at most one header’s worth of extra storage. Clone its `Bytes` directly for fanout.

## kodecs-rtmp 0.6 -> 0.7

The Flash Player 9 HMAC handshake was removed in [#615](https://github.com/moq-dev/kodecs/pull/615). The crate now speaks only RTMP's simple C0/C1/C2 and S0/S1/S2 handshake.

`amf0::Value`, `amf0::Amf0DeserializationError`, and `amf0::Amf0SerializationError`
are now `#[non_exhaustive]`. Add a wildcard arm to exhaustive matches, including
matches on the single variant of `Amf0SerializationError`.

## kodecs-rtmp 0.5 -> 0.6

The `sessions`, `handshake`, `chunk_io`, and `messages` modules are gone. `Server` and `Client`,
which 0.5 shipped beside them, replace all four: each runs the handshake and the commands up to
the one publish or play itself, then becomes a role.

Every state holds the connection's `Io`. Where a session took `handle_input(&bytes, elapsed)`
and returned packets and events, now:

```rust
// After each poll, until the next read:
let io = state.io();
stream.write_all(io.outgoing())?;
io.sent(io.outgoing().len());
io.read(&bytes)?; // only while io.wants_read()
// Then poll until it returns None, handling each message.
```

Bytes leave in the order `Io` holds them, and a message read ahead of an error is returned before
it. The [`server`](src/server.rs) and [`client`](src/client.rs) module docs show whole loops.

### Serving

| 0.5 | 0.6 |
| --- | --- |
| `Handshake::new(PeerType::Server)` and `process_bytes` | `Server::new(config, seed)`; `seed` is 32 fresh random bytes |
| `ServerSession::new(config)` | the same `Server` |
| `handle_input` | `io().read(bytes)`, then `Server::poll_request`, `Publisher::poll_message`, or `Player::poll_closed` |
| `ServerSessionEvent::ConnectionRequested` | `Request::connect()`, once the client asks to publish or play |
| `accept_connect` | none: every connect is accepted |
| `reject_connect` | `reject` on the request |
| `set_connect_response_properties` | `server::Config::connect_properties` |
| `PublishStreamRequested`, `PlayStreamRequested` | `Step::Request(Request::Publish(_) \| Request::Play(_))` |
| `accept_publish`, `accept_play` | `Publish::accept`, `Play::accept`, which return the role |
| `reject_publish`, `reject_play` | `reject`, which returns the `Io` to send before closing |
| `PlayStartValue::{LiveOrRecorded, LiveOnly, StartTimeInSeconds}`, `duration` | `PlayStart::{LiveOrRecorded, Live, Recorded}` and `PlayOptions::duration`, as `Duration` |
| `VideoDataReceived`, `AudioDataReceived`, `DataReceived` | `server::Message::{Video, Audio, Data}` |
| `PublishStreamFinished` | `Message::End`, or `Publish::poll_closed` before accepting |
| `PlayStreamFinished` | `poll_closed` |
| `send_video_data`, `send_audio_data` | `Player::{send_video, send_audio}` |
| `send_metadata(&StreamMetadata)` | `Player::send_data` with `amf0::serialize`'s bytes |
| `finish_playing` | `Player::finish`, which returns the `Io` to send before closing |
| `ServerSessionConfig`'s sizes, `fms_version`, and `send_on_bw_done_message_on_start` | fixed at 0.5's defaults; `connect_properties` can replace `fmsVer` |

### Dialing

| 0.5 | 0.6 |
| --- | --- |
| `Handshake::new(PeerType::Client)`, `ClientSession::new(config)` | `Client::publish(config, app, stream_key, seed)` or `Client::play(...)` |
| `request_connection`, `request_publishing`, `request_playback` | none: the client sends each as its turn comes. It always publishes `live` |
| `set_connect_request_properties` | `client::Config::connect_properties` |
| `ConnectionRequestAccepted` | `connected()` on the role |
| `PublishRequestAccepted`, `PlaybackRequestAccepted` | `Step::Ready(role)` from `Client::poll_ready` |
| `ConnectionRequestRejected`, `PublishRequestRejected`, `PlaybackRequestRejected` | `Step::Refused`, whose `Refusal::command` says which |
| `publish_video_data`, `publish_audio_data`, `publish_data` | `Publisher::{send_video, send_audio, send_data}` |
| `publish_metadata(&StreamMetadata)` | `Publisher::send_data` with `amf0::serialize`'s bytes |
| `VideoDataReceived`, `AudioDataReceived` | `client::Message::{Video, Audio}` |
| `StreamMetadataReceived`, `UnhandleableAmf0Data` | `client::Message::Data`, undecoded: read it with `amf0::Values::decode` |
| `UnhandleableOnStatusCode` | `Message::Status` or `Publisher::poll_status`; a failure is `Error::Status` |
| `PlaybackFinished` | `Message::End` |
| `stop_publishing` | `Publisher::finish`, which returns the `Io` to send before closing |
| `stop_playback` | close the socket |
| `ClientSessionConfig`'s sizes, `flash_version`, and buffer length | fixed at 0.5's defaults; `connect_properties` can replace `flashVer` |

### Gone

- `ServerSessionError`, `ClientSessionError`, `CodecError`, and the handshake, chunk, and message
  errors are one `kodecs_rtmp::Error`. After an error from a poll, send what `io()` still holds and
  close the connection.
- `Packet::can_be_dropped` and the arguments that set it. To shed load, skip a frame before
  sending it, going by how much `Io::outgoing` holds.
- `send_ping_request`, `peer_bandwidth`, and the acknowledgement and ping events. The connection
  still answers pings and applies bandwidth limits.
- `StreamMetadata`. Its keys are the AMF0 properties of `onMetaData`.
- A second publish or play on one connection. Dial again.
- `UnhandleableMessageReceived` and `UnhandleableAmf0Command`: what means nothing to the role is
  skipped.
- Reading or writing raw chunks and messages.

`FourCcSupport` and `PublishMode` moved from `sessions` to the crate root.

## kodecs-rtmp 0.4 -> 0.5

- `ServerSessionEvent::{DataReceived, AudioDataReceived, VideoDataReceived}` no longer carry
  `app_name` and `stream_key`. A session publishes one stream at a time: keep the names from
  its `PublishStreamRequested`, or read `app_name()` and `stream_key()` on
  `ServerSession<Publishing>`.
- `StreamMetadata::{video_frame_rate, video_bitrate_kbps, audio_bitrate_kbps}` are
  `Option<f64>` holding the number exactly as sent. Nothing rounds or clamps them now, so
  reject the negative, infinite, or NaN rates you can't use.

## kodecs-rtmp 0.3 -> 0.4

- `ChunkDeserializationError` and `ChunkSerializationError` are `#[non_exhaustive]`: add a
  wildcard arm to exhaustive matches.
- `ChunkDeserializationError::InvalidExtendedTimestamp` is gone, since such timestamps
  now decode. Once `get_next_message` returns an error, it returns the new `Poisoned`
  variant for all later input; drop the connection on the first error, as the sessions do.
- `ChunkSerializationError::MessageTooLong::size` is a `usize` holding the full length.
- A playing client raises `ClientSessionEvent::PlaybackFinished` on `NetStream.Play.Complete`
  and is back in `Connected`, having deleted the stream. Code that matched
  `UnhandleableOnStatusCode { code: "NetStream.Play.Complete", .. }`, or an `onPlayStatus`
  `UnhandleableAmf0Data`, to end playback must match
  `PlaybackFinished` instead; a wildcard arm compiles but no longer sees the end. Don't call
  `stop_playback` afterwards.
- `ClientSessionError::CreateStreamFailed` is gone: a refused `createStream` raises
  `PublishRequestRejected` or `PlaybackRequestRejected` and leaves the session `Connected`, so
  handle it there instead of as a connection-ending error.
- `request_publishing` and `request_playback` fail with the new
  `ClientSessionError::StreamAlreadyRequested` while an earlier request awaits its
  `createStream` answer; request again once the session is back in `Connected`.
- A server in `PublishRequested` or `PlayRequested` moves to `Completed` with
  `PublishStreamFinished` or `PlayStreamFinished` when its client closes or deletes the stream,
  so an application still deciding whether to accept must drop the request on those events.

## kodecs-rtmp 0.2 -> 0.3

The handshake and both sessions are typestates: each type parameter names a
protocol state, and calls that change the state consume the value and return
it in the new state. The `sessions::client` and `sessions::server` modules are
public and export the state types.

### Handshake

`Handshake` is `Handshake<S>`. `Handshake::new` returns `Handshake<Initial>`.

- `generate_outbound_p0_and_p1()` consumes the handshake and returns
  `(Handshake<WaitingForP0>, Vec<u8>)`.
- `process_bytes` consumes the handshake and returns `HandshakeStep` in place of
  `HandshakeProcessResult`. `HandshakeStep::InProgress` carries the
  `handshake: HandshakeInProgress` to feed the next bytes into, alongside
  `response_bytes`. `Completed` is unchanged.
- `HandshakeError::{HandshakeAlreadyCompleted, UnknownPacket1Format}` are gone.

```rust
let (handshake, p0_and_p1) = Handshake::new(PeerType::Client).generate_outbound_p0_and_p1();
let mut handshake = HandshakeInProgress::WaitingForP0(handshake);
// For each read from the peer:
handshake = match handshake.process_bytes(&bytes)? {
    HandshakeStep::InProgress { handshake, response_bytes } => {
        // Send response_bytes, then keep reading.
        handshake
    }
    HandshakeStep::Completed { response_bytes, remaining_bytes } => {
        // Send response_bytes, then feed remaining_bytes to the session.
        break;
    }
};
```

### Sessions

`ClientSession` is `ClientSession<S>`, with `client::{Disconnected, Connected,
PlayRequested, Playing, PublishRequested, Publishing}`; `ClientSession::new`
returns `ClientSession<Disconnected>`. `ServerSession` is `ServerSession<S>`,
with `server::{Started, ConnectRequested, Connected, StreamCreated,
PublishRequested, PlayRequested, Publishing, Playing, Completed}`;
`ServerSession::new` returns `ServerSession<Started>`. `ClientState` is now
the marker trait for the client states instead of an enum, and `ServerState`
is the server's.

`handle_input` consumes the session and returns the session in whatever state
the input moved it to, as `ClientSessionAny` or `ServerSessionAny`, together
with the results: `Ok((session, results))`. Both enums also have
`handle_input` and `send_ping_request`, so a read loop can keep the enum and
match it only to call state-specific methods. An `Err` from `handle_input` ends
the session.

```rust
let (next, results) = session.handle_input(&bytes, elapsed)?;
session = next;
```

Only the state that allows a call has it, so a call in the wrong state no
longer compiles instead of returning an error:

| Session | Call | State |
| --- | --- | --- |
| Client | `set_connect_request_properties`, `request_connection` | `Disconnected` |
| Client | `request_playback`, `request_publishing` | `Connected` |
| Client | `stop_playback` | `PlayRequested`, `Playing` |
| Client | `stop_publishing` | `PublishRequested`, `Publishing` |
| Client | `publish_metadata`, `publish_video_data`, `publish_audio_data`, `publish_data` | `Publishing` |
| Server | `send_metadata`, `send_video_data`, `send_audio_data`, `finish_playing` | `Playing` |

`stop_playback` and `stop_publishing` consume the session and return
`(ClientSession<Connected>, Packet)` in place of a result list. The request
methods leave the session where it is; `handle_input` moves it once the server
answers.

### Server requests

Requests are answered by state instead of by ID. The `request_id` field is gone
from `ServerSessionEvent::{ConnectionRequested, PublishStreamRequested,
PlayStreamRequested}`, and `accept_request` and `reject_request` are replaced:

| Event | Session state | Accept | Reject |
| --- | --- | --- | --- |
| `ConnectionRequested` | `ConnectRequested` | `accept_connect(elapsed)` | `reject_connect(code, description, elapsed)` |
| `PublishStreamRequested` | `PublishRequested` | `accept_publish(elapsed)` | `reject_publish(code, description, elapsed)` |
| `PlayStreamRequested` | `PlayRequested` | `accept_play(elapsed)` | `reject_play(code, description, elapsed)` |

Each consumes the session and returns it in the next state with the results:
`Connected`, `Publishing`, or `Playing` on accept, and `Completed` on reject.

Media for playback goes out on stream 1, so the `Playing` session's
`send_metadata`, `send_video_data`, and `send_audio_data` drop their
`stream_id` argument. `finish_playing(elapsed)` drops it too and returns
`(ServerSession<Completed>, Packet)`. Every state from `ConnectRequested` to
`Playing` exposes `app_name()`, and those after a `publish` or `play` request
expose `stream_key()`.

### Removed errors

| Type | Removed variants |
| --- | --- |
| `ClientSessionError` | `CantConnectWhileAlreadyConnected`, `NoKnownActiveStreamIdWhenRequired` |
| `ServerSessionError` | `InvalidRequestId`, `ActionAttemptedOnInactiveStream` |

`ClientSessionError::SessionInInvalidState::current_state` is the state's name
as a `&'static str`.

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
