use crate::FourCcSupport;
use crate::api;
use std::fmt;

/// What the client said about itself in its `connect` command.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct Connect {
	/// The application name exactly as sent. A trailing `/` is kept, so `rtmp://host/demo//cam`
	/// (app `demo/`) differs from `rtmp://host/demo/cam` (app `demo`). `Debug` leaves out a query, as in `tc_url`.
	pub app: String,
	/// The URL the client dialed as it reported it in `tcUrl`, when it sent one. Its
	/// query may carry a token, so `Debug` tells only whether there is a URL.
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

impl fmt::Debug for Connect {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// Without a rest pattern, a new field has to decide whether it is a secret.
		let Self {
			app,
			tc_url,
			caps_ex,
			video_fourccs,
			audio_fourccs,
			object_encoding,
		} = self;
		// Clients build the URL from the application, so a query in one is in the other too.
		let query = app.find('?');
		let app = &app[..query.unwrap_or(app.len())];
		let hidden = if query.is_some() { "?[redacted]" } else { "" };
		f.debug_struct("Connect")
			.field("app", &format_args!("\"{}{hidden}\"", app.escape_debug()))
			.field("tc_url", &tc_url.as_ref().map(|_| format_args!("[redacted]")))
			.field("caps_ex", caps_ex)
			.field("video_fourccs", video_fourccs)
			.field("audio_fourccs", audio_fourccs)
			.field("object_encoding", object_encoding)
			.finish()
	}
}

#[cfg(test)]
impl Connect {
	/// Reads `connect`'s command object, or `None` when it names no application.
	pub(crate) fn parse(object: api::Value<'_>) -> Result<Option<Self>, api::Amf0Error> {
		Ok(api::connect_info(object)?.map(Self::from_info))
	}
}

impl Connect {
	pub(super) fn from_info(info: api::ConnectInfo) -> Self {
		Self {
			app: info.app,
			tc_url: info.tc_url,
			caps_ex: info.caps,
			video_fourccs: FourCcSupport::new(info.video),
			audio_fourccs: FourCcSupport::new(info.audio),
			object_encoding: f64::from_bits(info.encoding),
		}
	}
}

#[cfg(test)]
mod test;
