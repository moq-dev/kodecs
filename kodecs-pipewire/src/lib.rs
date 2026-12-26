// The crate is empty off Linux, so its docs, whose links and example need the
// API, apply only there.
#![cfg_attr(not(target_os = "linux"), doc = "PipeWire streaming, available only on Linux.")]
#![cfg_attr(
	target_os = "linux",
	doc = r#"PipeWire streaming through `libpipewire-0.3.so.0` loaded at runtime.

A trimmed fork of [`pipewire-rs`](https://gitlab.freedesktop.org/pipewire/pipewire-rs) 0.10
that needs no PipeWire headers, `pkg-config`, or C compiler to build and links no
PipeWire library. Call [`load`] at setup to open `libpipewire-0.3.so.0`, or the unsafe
[`load_from`] to open a library at a specific path; once it succeeds,
the API follows upstream's, minus its `constants`, `device`, `factory`, `module`, `port`, and
`thread_loop` modules, `LoopRc`, idle and event sources, `deinit`, `*_cstr` variants, owned
`*Info` copies of borrowed `*InfoRef`s, lifetime-bound `*Box` owners (apart from `PropertiesBox`), and `PropertiesBox`'s `FromIterator` and `Extend`, with lossy
`Cow<str>` daemon strings in `core::Info`, `node::NodeState::Error`, and `link::LinkState::Error`, with the aligned
[`spa::pod::PodBuf`] in place of `PodSerializer`, with a [`spa::buffer::Data::fd`] that borrows the
descriptor of a kind that carries one, and with
[`Error::InteriorNul`] or `None` in place of upstream's panics on NUL bytes in strings and
NULL chunks, and with saturated loop timeouts and timer durations, skipped NULL info events,
and `EINVAL` for over `u32::MAX` stream params or client permissions and for audio channels
over the limit in place of its other panics, with no access to the C bindings or pointers,
with typed channel positions, metadata kinds, and `Buffers` and `Meta` keys in place of raw
constants, and with `client::Client`, `node::Node`, and
`metadata::Metadata` methods returning whether their request was sent. Loading needs libpipewire 0.3.50 or newer.

Unlike upstream, safe code cannot cause a use-after-free, data race, or null dereference:
listeners may outlive their objects and drop themselves from their callbacks, a stream,
core, context, loop, proxy, or registry dropped in a callback is destroyed after it, stream callbacks are
`Fn` over shared user data, `disconnect` refuses to run inside `connect`, buffers dequeue
only inside the `process` callback, lend one writable plane at a time, and leave it only as a
[`buffer::Lease`] on their descriptors, proxies hold
their core, property getters return copies, and streams refuse PipeWire's `RT_PROCESS` flag.

```no_run
use kodecs_pipewire::{context::ContextRc, main_loop::MainLoopRc};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    kodecs_pipewire::load()?;
    kodecs_pipewire::init();
    let mainloop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let _listener = registry
        .add_listener_local()
        .global(|global| println!("new global: {global:?}"))
        .register();
    mainloop.run();
    Ok(())
}
```

A main loop belongs to the thread that created it until it drops, so every callback runs there,
even one PipeWire's data thread asks for while the loop is not running.

Objects are not [`Send`]; drive a [`main_loop::MainLoop`] on its own thread and talk to
it through a [`channel`].

## Callbacks and blocking

[`main_loop::MainLoop::run`] blocks until quit, returning at once if the quit came first. Use
[`loop_::Loop::iterate`] for a bounded wait, or [`core::CoreRc::roundtrip`] to wait for the
daemon to answer. Requests such as [`core::Core::sync`] return before the reply. Keep driving the
loop to receive events, including errors reported later by the server.

Keep the listener returned by `register`. Dropping it stops future callbacks, even if
the current callback drops it. Callbacks run on the registering thread and may reenter
when you call PipeWire. Release mutable borrows before such calls. Blocking inside a
callback stalls the loop, and panicking across the C callback boundary aborts the process.

## Smart pointers to PipeWire objects

`*Rc` types share ownership of an object and hold a reference to the objects it depends
on, such as a core's context, so those stay alive in any drop order. `*Weak` types refer to
an `*Rc`'s object without keeping it alive. [`properties::PropertiesBox`] uniquely owns a
properties dictionary.
"#
)]
#![warn(missing_docs)]
#![cfg(target_os = "linux")]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects,
		clippy::await_holding_lock
	)
)]

pub mod buffer;
pub mod channel;
pub mod client;
pub mod context;
pub mod core;
#[cfg(any(test, feature = "fuzz"))]
#[cfg_attr(
	not(test),
	expect(
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects,
		reason = "a fuzz target's panics are its findings"
	)
)]
#[doc(hidden)]
pub mod fuzz;
pub mod keys;
pub mod link;
pub mod loop_;
pub mod main_loop;
/// Metadata properties attached to global objects.
pub mod metadata;
pub mod node;
pub mod permissions;
pub mod properties;
pub mod proxy;
pub mod registry;
pub mod spa;
pub mod stream;
/// PipeWire interface names advertised by the registry.
pub mod types;

mod error;
mod listener;
mod loader;
mod teardown;
#[cfg(test)]
mod tests;

pub use error::Error;
pub(crate) use loader::loaded;
pub use loader::{LoadError, load, load_from};

// C ABI declarations generated from the PipeWire client headers.
#[expect(clippy::allow_attributes, reason = "bindgen output")]
#[allow(
	dead_code,
	non_upper_case_globals,
	non_camel_case_types,
	non_snake_case,
	clippy::all,
	reason = "names, table, and unused items from the C headers"
)]
#[expect(
	unnameable_types,
	reason = "C ABI structs wrapped by public types in buffer and stream"
)]
mod sys;

/// Daemon text as UTF-8, replacing invalid bytes and mapping NULL to `""`.
///
/// # Safety
///
/// A non-NULL `ptr` must point to a NUL-terminated string that outlives `'a`.
pub(crate) unsafe fn lossy<'a>(ptr: *const std::os::raw::c_char) -> std::borrow::Cow<'a, str> {
	if ptr.is_null() {
		std::borrow::Cow::Borrowed("")
	} else {
		unsafe { std::ffi::CStr::from_ptr(ptr) }.to_string_lossy()
	}
}

/// A pointer libpipewire returns NULL only when allocation fails, aborting there like `std`'s
/// allocator.
pub(crate) fn allocated<T>(ptr: *mut T) -> std::ptr::NonNull<T> {
	std::ptr::NonNull::new(ptr).unwrap_or_else(|| std::alloc::handle_alloc_error(std::alloc::Layout::new::<T>()))
}

static INITIALIZED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// Initialize PipeWire once per process, reading `PIPEWIRE_DEBUG` for logging.
///
/// A no-op until [`load`] succeeds, so it never fails where PipeWire is absent.
pub fn init() {
	if let Ok(api) = loader::api() {
		INITIALIZED.get_or_init(|| unsafe { api.pw_init(std::ptr::null_mut(), std::ptr::null_mut()) });
	}
}

#[cfg(test)]
mod lossy {
	#[test]
	fn null_and_invalid_utf8() {
		assert_eq!(unsafe { super::lossy(std::ptr::null()) }, "");
		assert_eq!(unsafe { super::lossy(c"ok\xff".as_ptr()) }, "ok\u{fffd}");
	}
}
