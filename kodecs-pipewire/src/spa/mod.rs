//! SPA types for video and audio streaming.
/// Buffer storage, valid byte ranges and per-frame metadata.
pub mod buffer;
pub use buffer::meta;
pub mod param;
pub mod pod;
pub mod support;
#[cfg(test)]
mod test;
pub mod utils;

/// The length of a slice over `count` elements that C describes, or `None` when they span more
/// than `isize::MAX` bytes, which no Rust slice may. Only a 32-bit target can get there.
pub(crate) fn slice_len<T>(count: u32) -> Option<usize> {
	let len = usize::try_from(count).ok()?;
	isize::try_from(len.checked_mul(size_of::<T>())?).ok()?;
	Some(len)
}

/// [`slice_len`] for an array that PipeWire allocated whole.
///
/// # Panics
/// When it exceeds `isize::MAX` bytes, so `count` cannot describe an allocation.
pub(crate) fn array_len<T>(count: u32) -> usize {
	#[expect(clippy::expect_used, reason = "no allocation is that large")]
	slice_len::<T>(count).expect("an SPA array larger than any allocation")
}

// C ABI declarations generated from the PipeWire SPA headers.
#[expect(clippy::allow_attributes, reason = "bindgen output")]
#[allow(
	dead_code,
	missing_docs,
	non_upper_case_globals,
	non_camel_case_types,
	non_snake_case,
	clippy::unnecessary_operation,
	clippy::identity_op,
	reason = "names and unused items, some re-exported, from the C headers, and layout assertions"
)]
pub(crate) mod sys;

/// Invoke a required version-zero method on a live SPA interface.
/// Pass `version = n` before the method name for an optional versioned method.
///
/// # Safety
/// The interface, method table type, callback arguments, and calling thread
/// must satisfy the method's ABI contract.
macro_rules! spa_interface_call_method {
    ($interface:expr, $methods:ty, $method:ident $(, $arg:expr)* $(,)?) => {{
        $crate::spa::spa_interface_call_method!($interface, $methods, version = 0, $method $(, $arg)*)
            .expect("missing SPA interface method")
    }};
    ($interface:expr, $methods:ty, version = $version:expr, $method:ident $(, $arg:expr)* $(,)?) => {{
        let iface: *const $crate::spa::sys::spa_interface = $interface.cast();
        let cb = (*iface).cb;
        let table = cb.funcs.cast::<$methods>();
        // A previous interface version can have a shorter method table.
        if table.is_null() || (*table).version.checked_sub($version).is_none() {
            None
        } else {
            (*table).$method.map(|call| call(cb.data $(,$arg)*))
        }
    }};
}
pub(crate) use spa_interface_call_method;
