use crate::FourCcSupport;
use crate::api;

/// What the server said about itself when it accepted the connection.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Connected {
	/// The Enhanced RTMP `capsEx` capability bitmask, 0 when absent.
	pub caps_ex: u32,
	/// Video codecs the server can decode or forward, from its `videoFourCcInfoMap`, or its
	/// `fourCcList` without one. `None` when it advertised neither.
	pub video_fourccs: Option<FourCcSupport>,
	/// Audio codecs the server can decode or forward, from its `audioFourCcInfoMap`. `None` when
	/// it advertised none.
	pub audio_fourccs: Option<FourCcSupport>,
}

#[cfg(test)]
impl Connected {
	/// Reads the command object of `connect`'s result.
	pub(crate) fn parse(object: api::Value<'_>) -> Result<Self, api::Amf0Error> {
		api::connected_info(object).map(Self::from_info)
	}
}

impl Connected {
	pub(super) fn from_info(info: api::ConnectedInfo) -> Self {
		Self {
			caps_ex: info.caps,
			video_fourccs: info.video.map(FourCcSupport::new),
			audio_fourccs: info.audio.map(FourCcSupport::new),
		}
	}
}

#[cfg(test)]
mod test;
