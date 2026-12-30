/*!

RTMP chunk encoding and decoding, as described in section 5.3 of the
[RTMP specification](https://web.archive.org/web/20210226234346/https://www.adobe.com/content/dam/acom/en/devnet/rtmp/pdf/rtmp_specification_1.0.pdf).

Compressed headers refer to earlier chunks. Keep one [`ChunkDeserializer`] per connection. Its
[`Link`](crate::api::Link) has the header history of what we send.

Feed incoming bytes in wire order to [`ChunkDeserializer::get_next_message`].
After each [`MessagePayload`](crate::messages::MessagePayload), call it again with
an empty slice until it returns `Ok(None)`. Apply a peer's `SetChunkSize` to its
decoder before reading the next message.
*/

/// The largest chunk size in RTMP's 31-bit Set Chunk Size field.
#[cfg(any(test, feature = "fuzz"))]
pub(crate) const MAX_CHUNK_SIZE: u32 = 0x7fff_ffff;

mod deserialization_errors;
mod deserializer;
#[cfg(any(test, feature = "fuzz"))]
mod serialization_errors;
#[cfg(any(test, feature = "fuzz"))]
mod serializer;

pub(crate) use self::deserialization_errors::ChunkDeserializationError;
pub(crate) use self::deserializer::ChunkDeserializer;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use self::serialization_errors::ChunkSerializationError;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use self::serializer::ChunkSerializer;

#[cfg(test)]
mod test;
