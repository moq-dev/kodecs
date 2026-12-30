use crate::api;

/// The Enhanced RTMP FourCCs a peer advertised for one media kind.
#[derive(Debug, PartialEq, Clone, Default)]
pub struct FourCcSupport {
	/// Whether the peer advertised the `*` wildcard.
	pub any: bool,
	/// The explicit FourCC allow-list.
	pub fourccs: Vec<[u8; 4]>,
}

impl FourCcSupport {
	pub(crate) fn new(codecs: api::Codecs) -> Self {
		Self {
			any: codecs.any,
			fourccs: codecs.list,
		}
	}
}

#[cfg(test)]
mod test;
