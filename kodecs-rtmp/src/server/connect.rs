use crate::FourCcSupport;
use crate::api;

/// What the client said about itself in its `connect` command.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Connect {
	/// The application name exactly as sent. A trailing `/` is kept, so `rtmp://host/demo//cam`
	/// (app `demo/`) differs from `rtmp://host/demo/cam` (app `demo`).
	pub app: String,
	/// The URL the client dialed as it reported it in `tcUrl`, when it sent one.
	pub tc_url: Option<String>,
	/// The Enhanced RTMP `capsEx` capability bitmask, 0 when absent.
	pub caps_ex: u32,
	/// Video codecs the client can decode: `fourCcList` combined with the
	/// `videoFourCcInfoMap` entries that set the `CanDecode` bit.
	pub video_fourccs: FourCcSupport,
	/// Audio codecs the client can decode: `fourCcList` combined with the
	/// `audioFourCcInfoMap` entries that set the `CanDecode` bit.
	pub audio_fourccs: FourCcSupport,
	/// The AMF version the client asked for, which the result echoes.
	pub(crate) object_encoding: f64,
}

impl Connect {
	/// Reads `connect`'s command object, or `None` when it names no application.
	pub(crate) fn parse(object: api::Value<'_>) -> Result<Option<Self>, api::Amf0Error> {
		Ok(api::connect_info(object)?.map(|info| Self {
			app: info.app.to_owned(),
			tc_url: info.tc_url.map(str::to_owned),
			caps_ex: info.caps,
			video_fourccs: FourCcSupport::new(info.video),
			audio_fourccs: FourCcSupport::new(info.audio),
			object_encoding: f64::from_bits(info.encoding),
		}))
	}
}

#[cfg(test)]
mod test;
