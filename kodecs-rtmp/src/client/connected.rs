use crate::amf0::Value;
use crate::capabilities::{
	FOURCC_CAN_DECODE, FOURCC_CAN_FORWARD, FourCcSupport, parse_caps_ex, parse_fourcc_info_map, parse_fourcc_list,
};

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

impl Connected {
	/// Reads the command object of `connect`'s result.
	pub(crate) fn parse(object: Value<'_>) -> Result<Self, crate::api::Amf0Error> {
		let Some(properties) = object.get_object_properties() else {
			return Ok(Self::default());
		};
		let advertised = |name| {
			properties
				.get(name)
				.filter(|value| !matches!(value, Value::Null | Value::Undefined))
		};
		let accepted = |name| {
			advertised(name)
				.map(|value| parse_fourcc_info_map(value, FOURCC_CAN_DECODE | FOURCC_CAN_FORWARD))
				.transpose()
		};
		let video_fourccs = match accepted("videoFourCcInfoMap")? {
			Some(value) => Some(value),
			None => advertised("fourCcList").map(parse_fourcc_list).transpose()?,
		};
		Ok(Self {
			caps_ex: parse_caps_ex(properties),
			video_fourccs,
			audio_fourccs: accepted("audioFourCcInfoMap")?,
		})
	}
}

#[cfg(test)]
mod test;
