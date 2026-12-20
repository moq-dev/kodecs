use crate::bindings;

/// Owned VAEncSequenceParameterBufferAV1.
pub struct EncSequenceParameterBufferAV1(pub(crate) Box<bindings::VAEncSequenceParameterBufferAV1>);

/// Owned VAEncPictureParameterBufferAV1.
pub struct EncPictureParameterBufferAV1(pub(crate) Box<bindings::VAEncPictureParameterBufferAV1>);

/// Owned VAEncTileGroupBufferAV1.
pub struct EncTileGroupBufferAV1(pub(crate) Box<bindings::VAEncTileGroupBufferAV1>);
