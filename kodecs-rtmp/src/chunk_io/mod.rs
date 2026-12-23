/*!

RTMP chunk encoding and decoding, as described in section 5.3 of the
[RTMP specification](https://web.archive.org/web/20210226234346/https://www.adobe.com/content/dam/acom/en/devnet/rtmp/pdf/rtmp_specification_1.0.pdf).

Compressed headers refer to earlier chunks. Keep one [`ChunkDeserializer`] and one
[`ChunkSerializer`] per connection so each direction retains its own header history.

Feed incoming bytes in wire order to [`ChunkDeserializer::get_next_message`].
After each [`MessagePayload`](crate::messages::MessagePayload), call it again with
an empty slice until it returns `Ok(None)`. Apply a peer's `SetChunkSize` with
[`ChunkDeserializer::set_max_chunk_size`] before reading the next message.

Send outbound messages in serialization order.
*/

/// The largest chunk size in RTMP's 31-bit Set Chunk Size field.
pub(crate) const MAX_CHUNK_SIZE: u32 = 0x7fff_ffff;

mod chunk_header;
mod deserialization_errors;
mod deserializer;
mod serialization_errors;
mod serializer;

pub(crate) use self::deserialization_errors::ChunkDeserializationError;
pub(crate) use self::deserializer::ChunkDeserializer;
pub(crate) use self::serialization_errors::ChunkSerializationError;
pub(crate) use self::serializer::ChunkSerializer;

#[cfg(test)]
mod test;
