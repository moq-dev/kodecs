use crate::sys::{Symbols, pw_loop, pw_stream};
use std::{
	ffi::{OsStr, OsString},
	fmt,
	sync::OnceLock,
};

/// Failure to open libpipewire or resolve a required symbol.
#[derive(Debug, Clone)]
pub struct LoadError {
	// A string, not `libloading::Error`, so the loader stays out of the public API.
	reason: String,
}

impl fmt::Display for LoadError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "libpipewire-0.3 unavailable ({})", self.reason)
	}
}

impl std::error::Error for LoadError {}

/// `pw_stream_get_data_loop`, which PipeWire 1.1 added along with per-node data loops.
pub(crate) type StreamGetDataLoop = unsafe extern "C" fn(*mut pw_stream) -> *mut pw_loop;

struct Library {
	symbols: Symbols,
	// Resolved from the library `symbols` owns, so it stays valid as long as they do.
	stream_get_data_loop: Option<StreamGetDataLoop>,
}

const DEFAULT_PATH: &str = "libpipewire-0.3.so.0";

/// The first library selection and its outcome, cached for the process, failures included.
struct Selection {
	path: OsString,
	library: Result<Library, LoadError>,
}

static SELECTION: OnceLock<Selection> = OnceLock::new();

fn open(path: &OsStr) -> Result<Library, libloading::Error> {
	// SAFETY: every caller selects the libpipewire-0.3 ABI: the default soname, or a path whose
	// `load_from` caller vouches for it.
	let library = unsafe { libloading::Library::new(path) }?;
	// SAFETY: as above, the symbol has this signature.
	let stream_get_data_loop = unsafe { library.get::<StreamGetDataLoop>(b"pw_stream_get_data_loop\0") }
		.ok()
		.map(|symbol| *symbol);
	// SAFETY: as above. Resolve every required symbol before initializing the library.
	let symbols = unsafe { Symbols::from_library(library) }?;
	// SAFETY: the selection's OnceLock runs this once before publishing the symbols,
	// whether the first caller probes, supplies a path, or constructs an object directly.
	unsafe { symbols.pw_init(std::ptr::null_mut(), std::ptr::null_mut()) };
	Ok(Library {
		symbols,
		stream_get_data_loop,
	})
}

/// Select `path` if the slot is empty, else return the earlier selection.
fn select<'a>(slot: &'a OnceLock<Selection>, path: &OsStr) -> &'a Selection {
	slot.get_or_init(|| Selection {
		path: path.to_owned(),
		library: open(path).map_err(|error| {
			// libloading's Display says only "dlopen failed"; the loader message is its source.
			let reason = match std::error::Error::source(&error) {
				Some(source) => format!("{error}: {source}"),
				None => error.to_string(),
			};
			LoadError { reason }
		}),
	})
}

/// Use the earlier selection, or the default soname when there is none.
fn current(slot: &OnceLock<Selection>) -> Result<&Library, LoadError> {
	select(slot, OsStr::new(DEFAULT_PATH))
		.library
		.as_ref()
		.map_err(Clone::clone)
}

/// Select `path`, failing when another path was selected first.
fn load_with<'a>(slot: &'a OnceLock<Selection>, path: &OsStr) -> Result<&'a Library, LoadError> {
	let selection = select(slot, path);
	if selection.path != path {
		return Err(LoadError {
			reason: format!(
				"the process already selected {:?}, so {path:?} was not loaded",
				selection.path
			),
		});
	}
	selection.library.as_ref().map_err(Clone::clone)
}

pub(crate) fn api() -> Result<&'static Symbols, LoadError> {
	current(&SELECTION).map(|library| &library.symbols)
}

/// The optional `pw_stream_get_data_loop`, absent before PipeWire 1.1.
pub(crate) fn stream_get_data_loop() -> Option<StreamGetDataLoop> {
	current(&SELECTION).ok()?.stream_get_data_loop
}

/// The table behind a live PipeWire object, or a panic naming the missing [`load`] call.
pub(crate) fn loaded() -> &'static Symbols {
	match api() {
		Ok(api) => api,
		#[expect(clippy::panic, reason = "only `load` failing first gets here, a caller bug")]
		Err(e) => panic!("{e}; check kodecs_pipewire::load() first"),
	}
}

/// Load and initialize the runtime library once, reading `PIPEWIRE_DEBUG` for logging.
///
/// This loads `libpipewire-0.3.so.0` unless [`load_from`] selected a path first.
///
/// Constructors that return a [`Result`] fail with [`crate::Error::Load`] when this does,
/// but infallible ones such as [`crate::properties::PropertiesBox::new`] panic, so call
/// this first.
pub fn load() -> Result<(), LoadError> {
	api().map(|_| ())
}

/// Load and initialize libpipewire from `path`, such as an absolute Nix store path where no soname lookup finds it.
///
/// The process loads one library and caches the first selection, a failed one included.
/// Call this before any other function, [`load`] included: a later call with a different path
/// fails instead of silently keeping the earlier library, so a failed `load()` probe is
/// not followed by a `load_from` fallback.
///
/// # Safety
///
/// `path` must be a trusted, ABI-compatible libpipewire-0.3: loading runs its initializers, and the
/// safe API calls its symbols by name without checking their signatures.
pub unsafe fn load_from(path: impl AsRef<OsStr>) -> Result<(), LoadError> {
	load_with(&SELECTION, path.as_ref()).map(|_| ())
}

/// Load the library the Nix dev shell names, ahead of any soname lookup.
#[cfg(test)]
pub(crate) fn load_test() {
	let path = std::env::var_os("KODECS_LIBPIPEWIRE").expect("Linux tests require KODECS_LIBPIPEWIRE");
	// SAFETY: the dev shell names a real libpipewire-0.3.
	unsafe { load_from(path) }.unwrap();
}

#[cfg(test)]
mod test;
