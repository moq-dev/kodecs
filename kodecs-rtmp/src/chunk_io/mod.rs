/*!

RTMP chunk encoding and decoding, as described in section 5.3 of the
[RTMP specification](https://web.archive.org/web/20210226234346/https://www.adobe.com/content/dam/acom/en/devnet/rtmp/pdf/rtmp_specification_1.0.pdf).

The session owns the chunk decoder. The Rust peer harness drives its individual operations independently.
*/

/// The largest chunk size in RTMP's 31-bit Set Chunk Size field.
#[cfg(any(test, feature = "fuzz"))]
pub(crate) const MAX_CHUNK_SIZE: u32 = 0x7fff_ffff;

mod deserialization_errors;
#[cfg(any(test, feature = "fuzz"))]
mod deserializer;
#[cfg(any(test, feature = "fuzz"))]
mod serialization_errors;
#[cfg(any(test, feature = "fuzz"))]
mod serializer;

pub(crate) use self::deserialization_errors::ChunkDeserializationError;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use self::deserializer::ChunkDeserializer;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use self::serialization_errors::ChunkSerializationError;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use self::serializer::ChunkSerializer;

#[cfg(test)]
mod test;
