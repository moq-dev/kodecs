use std::{io, iter};

/// Entries read before a listing gives up on a driver that never ends it.
///
/// No USB camera reaches it: one counts its formats, its sizes per format,
/// and its intervals per size each in one descriptor byte (`bNumFormats`,
/// `bNumFrameDescriptors`, and `bFrameIntervalType` in USB Video Class 1.5).
pub(crate) const LIMIT: u32 = 256;

/// Lists what a `VIDIOC_ENUM_*` ioctl reports, calling `read` with each index
/// from zero as the caller asks for it.
///
/// `EINVAL` is how a driver marks the end. Any other error is yielded and ends
/// the list, as does reaching [`LIMIT`].
pub(crate) fn entries<T>(mut read: impl FnMut(u32) -> io::Result<T>) -> impl iter::FusedIterator<Item = io::Result<T>> {
	let mut next = Some(0);
	iter::from_fn(move || {
		let index = next.take()?;
		if index == LIMIT {
			return Some(Err(io::Error::new(
				io::ErrorKind::InvalidData,
				format!("the driver listed more than {LIMIT} entries"),
			)));
		}
		match read(index) {
			Ok(entry) => {
				next = Some(index + 1);
				Some(Ok(entry))
			}
			Err(err) if err.raw_os_error() == Some(libc::EINVAL) => None,
			Err(err) => Some(Err(err)),
		}
	})
	.fuse()
}

#[cfg(test)]
mod test;
