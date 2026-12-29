use crate::amf0::Value;
use crate::capabilities::{
	FOURCC_CAN_DECODE, FourCcSupport, merge_fourcc_support, parse_caps_ex, parse_fourcc_info_map, parse_fourcc_list,
};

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
	pub(crate) fn parse(object: Value<'_>) -> Result<Option<Self>, crate::api::Amf0Error> {
		let Value::Object(properties) = object else {
			return Ok(None);
		};
		let app = match properties.get("app") {
			Some(Value::Utf8String(app)) if !app.is_empty() => app.to_owned(),
			_ => return Ok(None),
		};
		// The only place plaintext RTMP carries the hostname, for servers that route by it.
		let tc_url = match properties.get("tcUrl") {
			Some(Value::Utf8String(url)) if !url.is_empty() => Some(url.to_owned()),
			_ => None,
		};
		let object_encoding = match properties.get("objectEncoding") {
			Some(Value::Number(number)) => number,
			_ => 0.0,
		};

		let combined = properties
			.get("fourCcList")
			.map(parse_fourcc_list)
			.transpose()?
			.unwrap_or_default();
		let decodable = |map| -> Result<FourCcSupport, crate::api::Amf0Error> {
			let mut support = combined.clone();
			if let Some(value) = properties.get(map) {
				merge_fourcc_support(&mut support, parse_fourcc_info_map(value, FOURCC_CAN_DECODE)?)?;
			}
			Ok(support)
		};
		Ok(Some(Self {
			app,
			tc_url,
			caps_ex: parse_caps_ex(properties),
			video_fourccs: decodable("videoFourCcInfoMap")?,
			audio_fourccs: decodable("audioFourCcInfoMap")?,
			object_encoding,
		}))
	}
}

#[cfg(test)]
mod test;
