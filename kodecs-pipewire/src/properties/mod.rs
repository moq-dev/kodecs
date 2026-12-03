// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

//! Properties are used to pass around arbitrary key/value pairs.
//!
//! This module contains wrappers for [`pw_properties`](crate::sys::pw_properties) and related items.

use std::{ffi::CString, fmt, ptr};

mod box_;
pub use box_::*;

/// Transparent wrapper around a [properties](self) object.
///
/// This does not own the underlying object and is usually seen behind a `&` reference.
///
/// For an owning wrapper that can construct properties, see [`PropertiesBox`].
///
/// For an explanation of these, see [Smart pointers to PipeWire
/// objects](crate#smart-pointers-to-pipewire-objects).
#[repr(transparent)]
pub struct Properties(crate::sys::pw_properties);

impl Properties {
	pub fn as_raw(&self) -> &crate::sys::pw_properties {
		&self.0
	}

	/// Obtain a pointer to the underlying `pw_properties` struct.
	///
	/// The pointer is only valid for the lifetime of the [`Properties`] struct the pointer was obtained from,
	/// and must not be dereferenced after it is dropped.
	///
	/// Ownership of the `pw_properties` struct is not transferred to the caller and must not be manually freed.
	pub fn as_raw_ptr(&self) -> *mut crate::sys::pw_properties {
		std::ptr::addr_of!(self.0).cast_mut()
	}

	pub fn dict(&self) -> &crate::spa::utils::dict::DictRef {
		unsafe { &*(&self.0.dict as *const crate::spa::sys::spa_dict as *const crate::spa::utils::dict::DictRef) }
	}

	// TODO: Impl as trait?
	pub fn to_owned(&self) -> PropertiesBox {
		unsafe {
			let ptr = crate::loaded().pw_properties_copy(self.as_raw_ptr());
			PropertiesBox::from_raw(ptr::NonNull::new_unchecked(ptr))
		}
	}

	pub fn get(&self, key: &str) -> Option<&str> {
		let key = CString::new(key).expect("key contains null byte");

		let res = unsafe { crate::loaded().pw_properties_get(self.as_raw_ptr().cast_const(), key.as_ptr()) };

		let res = if !res.is_null() {
			unsafe { Some(std::ffi::CStr::from_ptr(res)) }
		} else {
			None
		};

		// FIXME: Don't return `None` if result is non-utf8
		res.and_then(|res| res.to_str().ok())
	}

	pub fn insert<K, V>(&mut self, key: K, value: V)
	where
		K: Into<Vec<u8>>,
		V: Into<Vec<u8>>,
	{
		let k = CString::new(key).unwrap();
		let v = CString::new(value).unwrap();
		unsafe { crate::loaded().pw_properties_set(self.as_raw_ptr(), k.as_ptr(), v.as_ptr()) };
	}

	pub fn remove<T>(&mut self, key: T)
	where
		T: Into<Vec<u8>>,
	{
		let key = CString::new(key).unwrap();
		unsafe { crate::loaded().pw_properties_set(self.as_raw_ptr(), key.as_ptr(), std::ptr::null()) };
	}

	pub fn clear(&mut self) {
		unsafe { crate::loaded().pw_properties_clear(self.as_raw_ptr()) }
	}
}

impl AsRef<crate::spa::utils::dict::DictRef> for Properties {
	fn as_ref(&self) -> &crate::spa::utils::dict::DictRef {
		self.dict()
	}
}

impl fmt::Debug for Properties {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// FIXME: Debug-print dict key and values directly
		f.debug_tuple("Properties").field(self.as_ref()).finish()
	}
}

impl<K, V> Extend<(K, V)> for Properties
where
	K: Into<Vec<u8>>,
	V: Into<Vec<u8>>,
{
	fn extend<T: IntoIterator<Item = (K, V)>>(&mut self, iter: T) {
		for (k, v) in iter {
			self.insert(k, v);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn edit_and_copy() {
		crate::loader::load_test();
		let mut props = properties! { "K0" => "V0" };
		assert_eq!(props.dict().iter().collect::<Vec<_>>(), [("K0", "V0")]);

		let copy = props.clone();
		props.insert("K1", "V1");
		props.remove("K0");
		assert_eq!(props.dict().get("K0"), None);
		assert_eq!(props.dict().get("K1"), Some("V1"));
		assert_eq!(copy.dict().iter().collect::<Vec<_>>(), [("K0", "V0")]);

		let from_dict = PropertiesBox::from_dict(props.dict());
		let owned = std::ops::Deref::deref(&from_dict).to_owned();
		assert_eq!(owned.dict().iter().collect::<Vec<_>>(), [("K1", "V1")]);
	}
}
