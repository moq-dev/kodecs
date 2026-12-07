//! The hook every listener registers, kept sound whatever order it and its object drop in.

use std::{ffi::c_void, mem, ptr::NonNull, rc::Rc};

use crate::spa::sys::spa_hook;

/// A hook linked into an object's listener list, with the events table and callbacks it dispatches to.
///
/// Dropping it unlinks the hook, whether its object is alive or already destroyed: a proxy
/// object is held by a reference so its hook list outlives the hook, and an object that cleans
/// its list on destroy, such as a stream, marks the hook unlinked through `removed`.
pub(crate) struct Registration<E, C> {
	hook: Box<Hook>,
	// Read by PipeWire through the hook until it is unlinked.
	_events: Box<E>,
	// Shared with every dispatch in progress, so a callback dropping its own listener keeps running.
	_callbacks: Rc<C>,
	proxy: Option<NonNull<crate::sys::pw_proxy>>,
}

impl<E, C> Registration<E, C> {
	/// Register `callbacks` with `add`, which links the hook into its object's list.
	///
	/// `proxy`, when the object is a proxy, gains a reference released after the hook unlinks.
	///
	/// # Safety
	/// `add` must link the hook into a list on this thread that dispatches `events` with the data
	/// pointer it is given, which points to `C` and is valid only through [`dispatch`]. A `proxy`
	/// must be live and the object whose list `add` links into.
	pub(crate) unsafe fn new(
		events: E,
		callbacks: C,
		proxy: Option<NonNull<crate::sys::pw_proxy>>,
		add: impl FnOnce(*mut spa_hook, *const E, *mut c_void),
	) -> Self {
		// SAFETY: a zeroed hook is an unlinked one, and `add` links it at its stable heap address.
		let mut hook = Box::new(Hook {
			hook: unsafe { mem::zeroed() },
			owner_removed: None,
			owner_priv: std::ptr::null_mut(),
		});
		let events = Box::new(events);
		let callbacks = Rc::new(callbacks);
		if let Some(proxy) = proxy {
			// SAFETY: the caller passes a live proxy, released in `Drop`.
			unsafe { crate::loaded().pw_proxy_ref(proxy.as_ptr()) };
		}
		add(&mut hook.hook, &*events, Rc::as_ptr(&callbacks).cast_mut().cast());
		// Linking zeroes the hook, so set this afterward. PipeWire calls it when an owner cleans its
		// list. An owner can set its own first, as a stream does to forget a cached `process`
		// callback, so `unlinked` calls that one too.
		hook.owner_removed = hook.hook.removed.replace(unlinked);
		hook.owner_priv = hook.hook.priv_;
		Self {
			hook,
			_events: events,
			_callbacks: callbacks,
			proxy,
		}
	}

	/// Whether the hook is still in its object's list.
	#[cfg(test)]
	pub(crate) fn linked(&self) -> bool {
		!self.hook.hook.link.prev.is_null()
	}
}

impl<E, C> Drop for Registration<E, C> {
	fn drop(&mut self) {
		// SAFETY: the hook is either unlinked and zeroed by `unlinked`, or linked into a list kept
		// alive by the proxy reference or by its live owner on this thread. Drop runs once.
		unsafe { crate::spa::utils::hook::remove(&mut self.hook.hook) };
		if let Some(proxy) = self.proxy {
			// SAFETY: the reference taken in `new`; the proxy frees only once every reference is gone.
			unsafe { crate::loaded().pw_proxy_unref(proxy.as_ptr()) };
		}
	}
}

/// A hook with the `removed` callback its owner set, which [`unlinked`] replaces and calls.
#[repr(C)]
struct Hook {
	// First, so `unlinked` finds the rest from the hook's address.
	hook: spa_hook,
	owner_removed: Option<unsafe extern "C" fn(*mut spa_hook)>,
	owner_priv: *mut c_void,
}

/// Mark a hook unlinked, after running its owner's `removed`, so dropping its listener leaves
/// the freed list alone. Runs once, whether the owner cleans its list or the listener drops.
unsafe extern "C" fn unlinked(hook: *mut spa_hook) {
	let hook = hook.cast::<Hook>();
	// SAFETY: every hook with this callback is the first field of a live `Hook`, which PipeWire
	// or `Registration::drop` just unlinked.
	unsafe {
		(*hook).hook.removed = None;
		if let Some(removed) = (*hook).owner_removed.take() {
			(*hook).hook.priv_ = (*hook).owner_priv;
			removed(&mut (*hook).hook);
		}
		(*hook).hook.link = mem::zeroed();
	}
}

/// Run `f` on the callbacks behind a hook's or loop source's data pointer, keeping them alive
/// even if `f` drops the listener or source that owns them, and deferring any object an owner
/// dropped meanwhile destroys (see [`teardown`](crate::teardown)).
///
/// # Safety
/// `data` must be [`Rc::as_ptr`] of an `Rc<C>` that a live [`Registration`] or loop source holds.
pub(crate) unsafe fn dispatch<C, R>(data: *mut c_void, f: impl FnOnce(&C) -> R) -> R {
	// Declared first so it drops last: the callbacks' environment, released below if `f`
	// dropped their listener, can hold the last owner of an object libpipewire is using.
	let _dispatching = crate::teardown::Dispatching::enter();
	let data = data.cast_const().cast::<C>();
	// SAFETY: the registration's `Rc` holds a strong count, so this adds one for the dispatch.
	let callbacks = unsafe {
		Rc::increment_strong_count(data);
		Rc::from_raw(data)
	};
	f(&callbacks)
}
