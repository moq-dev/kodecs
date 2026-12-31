//! The client against the real `libpipewire-0.3.so.0` and a private headless daemon.

use crate::{
	Error,
	client::Client,
	context::ContextRc,
	core::{CoreRc, PW_ID_CORE},
	keys,
	link::{Link, LinkChangeMask, LinkState},
	loop_::Timeout,
	main_loop::MainLoopRc,
	metadata::Metadata,
	node::Node,
	permissions::{Permission, PermissionFlags},
	properties::properties,
	proxy::{Proxy, ProxyT},
	registry::{GlobalObject, RegistryRc},
	spa::{
		self,
		param::{
			ParamType,
			format::{FormatProperties as F, MediaSubtype, MediaType},
			format_utils,
			video::{VideoFormat, VideoInfoRaw},
		},
		pod::{self, Object, PodBuf, Property, Value},
		utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes, dict::DictRef},
	},
	stream::{
		Connect, Direction, Input, InputStream, ListenerLocalBuilder, OutputStream, StreamFlags, StreamListener,
		StreamRc, StreamState,
	},
	types::ObjectType,
};
use std::{
	cell::{Cell, OnceCell, RefCell},
	io::{BufRead, BufReader},
	os::{
		fd::AsRawFd,
		unix::{net::UnixStream, process::CommandExt},
	},
	panic::AssertUnwindSafe,
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	rc::Rc,
	sync::{
		atomic::{AtomicUsize, Ordering},
		mpsc,
	},
	time::{Duration, Instant},
};

/// A daemon with only the modules a client needs, no hardware, and no D-Bus.
/// `context.exec` runs after every module and object loads, so its output marks readiness.
const CONFIG: &str = r#"
context.properties = {
	core.daemon = true
	core.name = pipewire-0
	support.dbus = false
	mem.allow-mlock = false
}
context.spa-libs = {
	support.* = support/libspa-support
}
context.modules = [
	{ name = libpipewire-module-protocol-native }
	{ name = libpipewire-module-access }
	{ name = libpipewire-module-metadata }
	{ name = libpipewire-module-spa-node-factory }
	{ name = libpipewire-module-client-node }
	{ name = libpipewire-module-link-factory }
]
context.objects = [
	{ factory = metadata args = { metadata.name = default } }
]
context.exec = [
	{ path = "echo" args = "ready" }
]
"#;

/// Bounds a test that would otherwise wait forever on a broken daemon.
pub(crate) const DEADLINE: Duration = Duration::from_secs(10);

pub(crate) struct Daemon {
	child: Child,
	dir: PathBuf,
}

impl Daemon {
	fn start() -> Self {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		// An aborted run can leave a directory behind for a later process with the same PID,
		// so skip names that exist; `create_dir` still claims each one exclusively.
		let dir = loop {
			// Not `temp_dir()`: a deep `TMPDIR` pushes the daemon's sockets past the `sun_path` limit.
			let dir = Path::new("/tmp").join(format!(
				"kodecs-pipewire-{}-{}",
				std::process::id(),
				NEXT.fetch_add(1, Ordering::Relaxed)
			));
			match std::fs::create_dir(&dir) {
				Ok(()) => break dir,
				Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
				Err(error) => panic!("create {}: {error}", dir.display()),
			}
		};
		// The longest socket the daemon binds; `sun_path` holds 108 bytes including the NUL.
		let longest = dir.join("pipewire-0-manager");
		assert!(
			longest.as_os_str().len() < 108,
			"{} overflows sun_path",
			longest.display()
		);
		std::fs::write(dir.join("pipewire.conf"), CONFIG).unwrap();
		let mut command = Command::new("pipewire");
		command
			// Keep the host's runtime directory, configuration, journal, and session bus out.
			.env("XDG_RUNTIME_DIR", &dir)
			.env("PIPEWIRE_RUNTIME_DIR", &dir)
			.env("PIPEWIRE_CONFIG_DIR", &dir)
			.env("XDG_CONFIG_HOME", &dir)
			.env("PIPEWIRE_LOG_SYSTEMD", "false")
			.env_remove("DBUS_SESSION_BUS_ADDRESS")
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.process_group(0);
		// A panic inside a PipeWire callback aborts the test process before `Drop` runs,
		// so the kernel kills the daemon when its spawning thread dies.
		// SAFETY: prctl is async-signal-safe and touches no parent state.
		unsafe {
			command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
				0 => Ok(()),
				_ => Err(std::io::Error::last_os_error()),
			});
		}
		let child = command.spawn().expect("the Nix dev shell provides the pipewire daemon");
		let mut daemon = Self { child, dir };
		let stdout = daemon.child.stdout.take().unwrap();
		let (tx, rx) = mpsc::channel();
		std::thread::spawn(move || {
			let mut line = String::new();
			let _ = tx.send(BufReader::new(stdout).read_line(&mut line).map(|_| line));
		});
		let line = rx
			.recv_timeout(DEADLINE)
			.expect("pipewire never signalled readiness")
			.unwrap();
		assert_eq!(line, "ready\n", "pipewire exited: {:?}", daemon.child.try_wait());
		daemon
	}

	fn socket(&self) -> PathBuf {
		self.dir.join("pipewire-0")
	}
}

impl Drop for Daemon {
	fn drop(&mut self) {
		// Only the daemon this test spawned, by its PID.
		let _ = self.child.kill();
		let _ = self.child.wait();
		let _ = std::fs::remove_dir_all(&self.dir);
	}
}

/// A main loop that quits with a failure once [`DEADLINE`] passes.
pub(crate) fn run(mainloop: &MainLoopRc) {
	let expired = Rc::new(Cell::new(false));
	let timer = mainloop.loop_().add_timer({
		let mainloop = mainloop.downgrade();
		let expired = expired.clone();
		move |_| {
			expired.set(true);
			mainloop.upgrade().unwrap().quit();
		}
	});
	timer.update_timer(Some(DEADLINE), None).into_result().unwrap();
	mainloop.run();
	assert!(!expired.get(), "timed out");
}

pub(crate) fn setup() -> (Daemon, MainLoopRc, ContextRc) {
	crate::loader::load_test();
	let daemon = Daemon::start();
	let mainloop = MainLoopRc::new(None).unwrap();
	let context = ContextRc::new(&mainloop, None).unwrap();
	(daemon, mainloop, context)
}

/// A main loop that lives for the process. `lsan.supp` names this function, so keep its name.
#[inline(never)]
fn leak_main_loop(mainloop: &MainLoopRc) -> &'static MainLoopRc {
	Box::leak(Box::new(mainloop.clone()))
}

fn serialize(object: Object) -> PodBuf {
	PodBuf::new(&Value::Object(object)).unwrap()
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn registry_and_default_metadata() {
	let (daemon, mainloop, context) = setup();
	// cpal's path: name the socket in the connection properties.
	let socket = daemon.socket();
	let core = context
		.connect_rc(Some(properties! { *keys::REMOTE_NAME => socket.to_str().unwrap() }))
		.unwrap();
	let registry = core.get_registry_rc().unwrap();

	let types = Rc::new(RefCell::new(Vec::new()));
	let changes = Rc::new(RefCell::new(Vec::new()));
	let bound = Rc::new(RefCell::new(None));
	let _listener = registry
		.add_listener_local()
		.global({
			let registry = registry.downgrade();
			let (types, changes, bound, mainloop) =
				(types.clone(), changes.clone(), bound.clone(), mainloop.downgrade());
			move |global| {
				types.borrow_mut().push(global.type_.clone());
				let name = global.props.and_then(|props| props.get("metadata.name"));
				if global.type_ != ObjectType::Metadata || name != Some("default") {
					return;
				}
				let metadata: Metadata = registry.upgrade().unwrap().bind(global).unwrap();
				let listener = metadata
					.add_listener_local()
					.property({
						let (changes, mainloop) = (changes.clone(), mainloop.upgrade().unwrap().downgrade());
						move |subject, key, type_, value| {
							changes.borrow_mut().push((
								subject,
								key.map(str::to_owned),
								type_.map(str::to_owned),
								value.map(str::to_owned),
							));
							mainloop.upgrade().unwrap().quit();
							0
						}
					})
					.register();
				metadata
					.set_property(
						0,
						"default.audio.sink",
						Some("Spa:String:JSON"),
						Some(r#"{"name":"kodecs"}"#),
					)
					.unwrap();
				*bound.borrow_mut() = Some((metadata, listener));
			}
		})
		.register();
	run(&mainloop);

	assert!(types.borrow().contains(&ObjectType::Core));
	assert_eq!(
		*changes.borrow(),
		[(
			0,
			Some("default.audio.sink".to_owned()),
			Some("Spa:String:JSON".to_owned()),
			Some(r#"{"name":"kodecs"}"#.to_owned())
		)]
	);
}

pub(crate) const SIZE: Rectangle = Rectangle { width: 64, height: 48 };
pub(crate) const STRIDE: u32 = SIZE.width * 4;
pub(crate) const FRAME: u32 = STRIDE * SIZE.height;

pub(crate) fn video_format(format: VideoFormat, size: Value) -> PodBuf {
	serialize(pod::object!(
		SpaTypes::ObjectParamFormat,
		ParamType::EnumFormat,
		pod::property!(F::MediaType, Id, MediaType::Video),
		pod::property!(F::MediaSubtype, Id, MediaSubtype::Raw),
		pod::property!(F::VideoFormat, Id, format),
		Property::new(F::VideoSize.as_raw(), size),
		pod::property!(F::VideoFramerate, Fraction, Fraction { num: 30, denom: 1 }),
	))
}

fn buffers() -> PodBuf {
	let data = (1 << spa::buffer::DataType::MemFd.as_raw()) | (1 << spa::buffer::DataType::MemPtr.as_raw());
	serialize(Object {
		type_: SpaTypes::ObjectParamBuffers.as_raw(),
		id: ParamType::Buffers.as_raw(),
		properties: vec![
			Property::new(spa::sys::SPA_PARAM_BUFFERS_buffers, Value::Int(4)),
			Property::new(spa::sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
			Property::new(spa::sys::SPA_PARAM_BUFFERS_size, Value::Int(FRAME as i32)),
			Property::new(spa::sys::SPA_PARAM_BUFFERS_stride, Value::Int(STRIDE as i32)),
			Property::new(
				spa::sys::SPA_PARAM_BUFFERS_dataType,
				Value::Choice(pod::ChoiceValue::Int(Choice(
					ChoiceFlags::empty(),
					ChoiceEnum::Flags {
						default: data,
						flags: Vec::new(),
					},
				))),
			),
		],
	})
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn video_stream_negotiates_and_flows() {
	let (daemon, mainloop, context) = setup();
	// moq-video's path: hand over an already connected socket, as the portal does.
	let core = context
		.connect_fd_rc(UnixStream::connect(daemon.socket()).unwrap().into(), None)
		.unwrap();
	let registry = core.get_registry_rc().unwrap();
	let video = properties! { *keys::MEDIA_TYPE => "Video" };
	let source = OutputStream::new(core.clone(), "kodecs-source", video.clone()).unwrap();
	let sink = InputStream::new(core.clone(), "kodecs-sink", video).unwrap();

	fn listen<'a, D: Direction>(stream: &'a StreamRc<D>, role: &'static str) -> ListenerLocalBuilder<'a, D> {
		stream
			.add_listener_local()
			.param_changed(move |stream, id, param| {
				let Some(param) = param.filter(|_| id == ParamType::Format) else {
					return;
				};
				assert_eq!(
					format_utils::parse_format(param).unwrap(),
					(MediaType::Video, MediaSubtype::Raw)
				);
				let mut info = VideoInfoRaw::new();
				info.parse(param).unwrap();
				assert_eq!((info.format(), info.size()), (VideoFormat::BGRx, SIZE), "{role}");
				let buffers = buffers();
				stream
					.update_params(&[&buffers])
					.unwrap_or_else(|e| panic!("{role}: {e}"));
			})
			.state_changed(move |_, _, new| {
				assert!(!matches!(new, StreamState::Error(_)), "{role}: {new:?}");
			})
	}

	let received = Rc::new(Cell::new(None));
	// libpipewire 1.x caches the first `process` callback outside the hook list, until the hook's
	// own `removed` forgets it; a stale cache would call this freed closure instead of the next.
	drop(
		source
			.add_listener_local()
			.process(|_| panic!("a dropped listener processed"))
			.register(),
	);
	let frames = Cell::new(0);
	let _source = listen(&source, "source")
		.process(move |stream| {
			let Some(mut buffer) = stream.dequeue_buffer() else {
				return;
			};
			frames.set(frames.get() + 1);
			buffer.data_mut(0).expect("mapped buffer").fill(frames.get() as u8);
			let chunk = buffer.chunk_mut(0).unwrap();
			*chunk.offset_mut() = 0;
			*chunk.size_mut() = FRAME;
			*chunk.stride_mut() = STRIDE as i32;
		})
		.register();
	// The sink's only owner, which its first frame drops.
	let owner = Rc::new(RefCell::new(None));
	// Whether disconnecting and running the loop, which would unmap the borrowed buffer, panicked,
	// whether dropping the sink's last owner did, and the sink's name after that drop.
	let refused = Rc::new(RefCell::new(None));
	// Disconnecting after returning the buffer would still free a node libpipewire uses.
	let released = Rc::new(Cell::new(None));
	let sink_listener = Rc::new(
		listen(&sink, "sink")
			.process({
				let (received, refused, released, owner, mainloop) = (
					received.clone(),
					refused.clone(),
					released.clone(),
					owner.clone(),
					mainloop.downgrade(),
				);
				move |stream| {
					let Some(buffer) = stream.dequeue_buffer() else {
						return;
					};
					// The stream lives until this first callback returns.
					if received.get().is_some() {
						return;
					}
					let panics = |action: &dyn Fn()| std::panic::catch_unwind(AssertUnwindSafe(action)).is_err();
					let mainloop = mainloop.upgrade().unwrap();
					*refused.borrow_mut() = Some((
						panics(&|| drop(stream.disconnect())),
						panics(&|| {
							let _ = mainloop.loop_().iterate(Timeout::None);
						}),
						panics(&|| drop(owner.borrow_mut().take())),
						stream.name(),
					));
					// Destroying the stream would have unmapped the buffer.
					let data = &buffer.datas()[0];
					let size = data.chunk().expect("chunk").size() as usize;
					let bytes = &data.data().expect("mapped buffer")[..size];
					received.set(Some((size, bytes[0], bytes.iter().all(|&b| b == bytes[0]))));
					drop(buffer);
					released.set(errno(stream.disconnect()));
				}
			})
			.register(),
	);

	let fixed = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	let range = Value::Choice(pod::ChoiceValue::Rectangle(Choice(
		ChoiceFlags::empty(),
		ChoiceEnum::Range {
			default: Rectangle {
				width: 320,
				height: 240,
			},
			min: Rectangle { width: 1, height: 1 },
			max: Rectangle {
				width: 4096,
				height: 4096,
			},
		},
	)));
	// Two offers prove the pod array reaches C intact: the sink's first is one the source lacks.
	let sink_offers = [VideoFormat::NV12, VideoFormat::BGRx].map(|format| video_format(format, range.clone()));
	// The source drives the graph, so it produces a frame only when triggered.
	source
		.connect(Connect {
			flags: StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS,
			params: &[&fixed],
			..Default::default()
		})
		.unwrap();
	sink.connect(Connect {
		flags: StreamFlags::MAP_BUFFERS,
		params: &sink_offers.each_ref().map(|offer| &**offer),
		..Default::default()
	})
	.unwrap();

	let sink_weak = sink.downgrade();
	*owner.borrow_mut() = Some(sink);

	// With no session manager, link the streams once both expose their ports, and bind
	// the source node to enumerate its formats as moq-video's camera path does. Then act
	// as the source's frame clock, triggering a cycle every frame interval until a frame
	// arrives and the enumerated formats are back.
	let offers = Rc::new(RefCell::new(Vec::new()));
	let linked = RefCell::new(None);
	// Whether the link became active, and the format it negotiated.
	let link_seen = Rc::new(RefCell::new((false, None)));
	let clock = mainloop.loop_().add_timer({
		let (source, sink, offers) = (source.downgrade(), sink_weak, offers.clone());
		let (received, sink_listener, mainloop) = (received.clone(), sink_listener.clone(), mainloop.downgrade());
		let link_seen = link_seen.clone();
		move |_| {
			// A later iteration destroys the sink its first frame dropped, unlinking its listener.
			// Its link's events arrive apart from its frames, so wait for those too.
			let active = matches!(*link_seen.borrow(), (true, Some(_)));
			if received.get().is_some() && !offers.borrow().is_empty() && !sink_listener.linked() && active {
				mainloop.upgrade().unwrap().quit();
				return;
			}
			let source = source.upgrade().unwrap();
			let paused = |state| matches!(state, StreamState::Paused | StreamState::Streaming);
			// Linking precedes every frame, so the sink is alive until then.
			let sink = || sink.upgrade().expect("the sink lives until its first frame");
			if linked.borrow().is_none() && paused(source.state()) && paused(sink().state()) {
				let sink = sink();
				let link: Link = core
					.create_object(
						"link-factory",
						&properties! {
							"link.output.node" => source.node_id().to_string(),
							"link.input.node" => sink.node_id().to_string(),
						},
					)
					.unwrap();
				let link_listener = link
					.add_listener_local()
					.info({
						let link_seen = link_seen.clone();
						let nodes = (source.node_id(), sink.node_id());
						move |info| {
							assert_eq!((info.output_node_id(), info.input_node_id()), nodes);
							let mut seen = link_seen.borrow_mut();
							if info.change_mask().contains(LinkChangeMask::STATE) {
								assert!(!matches!(info.state(), LinkState::Error(_)), "{info:?}");
								seen.0 |= info.state() == LinkState::Active;
							}
							if let Some(format) = info.format() {
								let mut negotiated = VideoInfoRaw::new();
								negotiated.parse(format).unwrap();
								seen.1 = Some((negotiated.format(), negotiated.size()));
							}
						}
					})
					.register();
				let node: Node = registry
					.bind(&GlobalObject {
						id: source.node_id(),
						permissions: PermissionFlags::empty(),
						type_: ObjectType::Node,
						version: 0,
						props: None::<&DictRef>,
					})
					.unwrap();
				let listener = node
					.add_listener_local()
					.param({
						let offers = offers.clone();
						move |_, id, _, _, param| {
							assert_eq!(id, ParamType::EnumFormat);
							let mut info = VideoInfoRaw::new();
							info.parse(param.unwrap()).unwrap();
							offers.borrow_mut().push((info.format(), info.size()));
						}
					})
					.register();
				node.enum_params(0, Some(ParamType::EnumFormat), 0, u32::MAX).unwrap();
				*linked.borrow_mut() = Some((link, link_listener, node, listener));
			}
			if source.state() == StreamState::Streaming {
				source.trigger_process().unwrap();
			}
		}
	});
	let frame = Duration::from_millis(33);
	clock.update_timer(Some(frame), Some(frame)).into_result().unwrap();
	run(&mainloop);

	assert_eq!(*refused.borrow(), Some((true, true, false, "kodecs-sink".to_owned())));
	assert_eq!(released.get(), Some(libc::EBUSY));
	assert!(owner.borrow().is_none());
	let (size, first, uniform) = received.get().unwrap();
	assert_eq!(size, FRAME as usize);
	assert!(first > 0 && uniform);
	assert_eq!(*offers.borrow(), [(VideoFormat::BGRx, SIZE)]);
	assert_eq!(*link_seen.borrow(), (true, Some((VideoFormat::BGRx, SIZE))));
}

/// The errno a stream call failed with, `None` if it succeeded.
pub(crate) fn errno(result: Result<(), Error>) -> Option<i32> {
	match result {
		Ok(()) => None,
		Err(Error::SpaError(error)) => Some(error.raw_os_error()),
		Err(error) => panic!("not an errno: {error:?}"),
	}
}

/// Whether each node picks its own loop, as of libpipewire 1.1.
fn node_loops() -> bool {
	crate::loader::stream_get_data_loop().is_some()
}

/// Connect to the private daemon by its socket path.
pub(crate) fn connect(daemon: &Daemon, context: &ContextRc) -> CoreRc {
	let socket = daemon.socket();
	context
		.connect_rc(Some(properties! { *keys::REMOTE_NAME => socket.to_str().unwrap() }))
		.unwrap()
}

/// The global id of the daemon's `default` metadata.
fn default_metadata(core: &CoreRc, registry: &RegistryRc) -> u32 {
	let id = Rc::new(Cell::new(None));
	let _listener = registry
		.add_listener_local()
		.global({
			let id = id.clone();
			move |global| {
				if global.props.and_then(|props| props.get("metadata.name")) == Some("default") {
					id.set(Some(global.id));
				}
			}
		})
		.register();
	core.roundtrip(DEADLINE).unwrap();
	id.get().expect("the daemon has default metadata")
}

fn metadata(registry: &RegistryRc, id: u32) -> Metadata {
	registry
		.bind(&GlobalObject {
			id,
			permissions: PermissionFlags::empty(),
			type_: ObjectType::Metadata,
			version: 0,
			props: None::<&DictRef>,
		})
		.unwrap()
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn proxy_and_registry_drop_in_their_own_callbacks() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let id = default_metadata(&core, &registry);

	// A metadata event drops its own proxy, whose destroy event must wait for the callback.
	let owner = Rc::new(RefCell::new(Some(metadata(&registry, id))));
	let events = Rc::new(RefCell::new(Vec::new()));
	let _destroyed = owner
		.borrow()
		.as_ref()
		.unwrap()
		.upcast_ref()
		.add_listener_local()
		.destroy({
			let events = events.clone();
			move || events.borrow_mut().push("destroyed")
		})
		.register();
	let _property = owner
		.borrow()
		.as_ref()
		.unwrap()
		.add_listener_local()
		.property({
			let (owner, events, mainloop) = (owner.clone(), events.clone(), mainloop.downgrade());
			move |_, key, _, _| {
				if key == Some("kodecs.dropped") {
					drop(owner.borrow_mut().take());
					events.borrow_mut().push("returned");
					mainloop.upgrade().unwrap().quit();
				}
				0
			}
		})
		.register();
	let other = metadata(&registry, id);
	other.set_property(0, "kodecs.dropped", None, Some("1")).unwrap();
	run(&mainloop);
	assert_eq!(*events.borrow(), ["returned", "destroyed"]);

	// A registry event drops the last owner of its registry, likewise.
	drop(registry);
	let owner = Rc::new(RefCell::new(Some(core.get_registry_rc().unwrap())));
	let events = Rc::new(RefCell::new(Vec::new()));
	let registry = owner.borrow().clone().unwrap();
	// A registry is a proxy, but no public handle exposes its destroy event; this borrowed
	// view never destroys it, and leaks only a core reference.
	// SAFETY: the registry is a live proxy `core` made.
	let view = std::mem::ManuallyDrop::new(unsafe {
		Proxy::new(
			std::ptr::NonNull::new(registry.as_raw_ptr().cast()).unwrap(),
			core.clone(),
		)
	});
	let _destroyed = view
		.add_listener_local()
		.destroy({
			let events = events.clone();
			move || events.borrow_mut().push("destroyed")
		})
		.register();
	let _global = registry
		.add_listener_local()
		.global({
			let (owner, events) = (owner.clone(), events.clone());
			move |_| {
				if owner.borrow_mut().take().is_some() {
					events.borrow_mut().push("returned");
				}
			}
		})
		.register();
	drop(registry);
	core.roundtrip(DEADLINE).unwrap();
	assert_eq!(*events.borrow(), ["returned", "destroyed"]);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn listener_outlives_its_proxy() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let id = default_metadata(&core, &registry);

	let first = metadata(&registry, id);
	let stale = first.add_listener_local().property(|_, _, _, _| 0).register();
	drop(first);
	// The daemon confirms the destroy, which frees the proxy unless the listener holds it.
	core.roundtrip(DEADLINE).unwrap();

	// A freed proxy's memory goes to the next proxy of its size, whose listener list the
	// stale listener would then unlink itself from, dropping this listener with it.
	let second = metadata(&registry, id);
	let changes = Rc::new(Cell::new(0));
	let _listener = second
		.add_listener_local()
		.property({
			let (changes, mainloop) = (changes.clone(), mainloop.downgrade());
			move |_, key, _, _| {
				if key == Some("kodecs.outlives") {
					changes.set(changes.get() + 1);
					mainloop.upgrade().unwrap().quit();
				}
				0
			}
		})
		.register();
	drop(stale);
	second.set_property(0, "kodecs.outlives", None, Some("1")).unwrap();
	run(&mainloop);
	assert_eq!(changes.get(), 1);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn proxy_keeps_its_core_connected() {
	let (daemon, mainloop, context) = setup();
	let id = {
		let core = connect(&daemon, &context);
		let registry = core.get_registry_rc().unwrap();
		default_metadata(&core, &registry)
	};
	let (metadata, listener) = {
		let core = connect(&daemon, &context);
		let registry = core.get_registry_rc().unwrap();
		let listener = registry.add_listener_local().global(|_| ()).register();
		(metadata(&registry, id), listener)
	};
	// The registry, its core, and this proxy's listeners outlive every handle the test
	// dropped; a stranded proxy would dereference its disconnected core here.
	let changes = Rc::new(Cell::new(0));
	let _changes = metadata
		.add_listener_local()
		.property({
			let (changes, mainloop) = (changes.clone(), mainloop.downgrade());
			move |_, key, _, _| {
				if key == Some("kodecs.connected") {
					changes.set(changes.get() + 1);
					mainloop.upgrade().unwrap().quit();
				}
				0
			}
		})
		.register();
	assert!(matches!(
		metadata.set_property(0, "kodecs\0connected", None, Some("1")),
		Err(Error::InteriorNul)
	));
	metadata.set_property(0, "kodecs.connected", None, Some("1")).unwrap();
	run(&mainloop);
	assert_eq!(changes.get(), 1);
	drop(metadata);
	drop(listener);
}

/// Node and metadata requests that cannot be sent return the errno, as a client's do.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn unsent_requests_fail() {
	use crate::sys::{pw_metadata_methods, pw_node_methods};
	use std::ffi::{c_char, c_int, c_void};

	unsafe extern "C" fn subscribe(_: *mut c_void, _: *mut u32, _: u32) -> c_int {
		-1
	}
	unsafe extern "C" fn enumerate(
		_: *mut c_void,
		_: c_int,
		_: u32,
		_: u32,
		_: u32,
		_: *const spa::sys::spa_pod,
	) -> c_int {
		-2
	}
	unsafe extern "C" fn set_param(_: *mut c_void, _: u32, _: u32, _: *const spa::sys::spa_pod) -> c_int {
		-3
	}
	unsafe extern "C" fn set(_: *mut c_void, _: u32, _: *const c_char, _: *const c_char, _: *const c_char) -> c_int {
		-4
	}
	unsafe extern "C" fn clear(_: *mut c_void) -> c_int {
		-5
	}
	static NODE: pw_node_methods = pw_node_methods {
		version: 0,
		add_listener: None,
		subscribe_params: Some(subscribe),
		enum_params: Some(enumerate),
		set_param: Some(set_param),
		send_command: None,
	};
	static METADATA: pw_metadata_methods = pw_metadata_methods {
		version: 0,
		add_listener: None,
		set_property: Some(set),
		clear: Some(clear),
	};

	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let id = default_metadata(&core, &registry);
	let metadata = metadata(&registry, id);
	// The daemon refuses to bind metadata as a node, but only once the loop runs.
	let node: Node = registry
		.bind(&GlobalObject {
			id,
			permissions: PermissionFlags::empty(),
			type_: ObjectType::Node,
			version: 0,
			props: None::<&DictRef>,
		})
		.unwrap();
	let param = PodBuf::new(&Value::Int(1)).unwrap();
	let requests = || {
		[
			node.subscribe_params(&[ParamType::EnumFormat]),
			node.enum_params(0, None, 0, u32::MAX),
			node.set_param(ParamType::Props, 0, &param),
			metadata.set_property(0, "kodecs.unsent", None, Some("1")),
			metadata.clear(),
		]
		.map(errno)
	};
	assert_eq!(requests(), [None; 5]);

	// libpipewire fails a request only when it cannot grow its send buffer, so stand in for it.
	let replace = |proxy: &Proxy, funcs: *const c_void| {
		// SAFETY: a proxy starts with its interface, which only this thread uses.
		unsafe { (*proxy.as_ptr().cast::<spa::sys::spa_interface>()).cb.funcs = funcs };
	};
	replace(node.upcast_ref(), (&raw const NODE).cast());
	replace(metadata.upcast_ref(), (&raw const METADATA).cast());
	assert_eq!(requests(), [Some(1), Some(2), Some(3), Some(4), Some(5)]);
}

/// A second connection watches and manages the first through its client object.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn client_events_and_requests() {
	let (daemon, _mainloop, context) = setup();
	let socket = daemon.socket();
	let watched = context
		.connect_rc(Some(properties! {
			*keys::REMOTE_NAME => socket.to_str().unwrap(),
			"kodecs.watched" => "before",
		}))
		.unwrap();
	// Errors the daemon relays to the watched connection.
	let errors = Rc::new(RefCell::new(Vec::new()));
	let _errors = watched
		.add_listener_local()
		.error({
			let errors = errors.clone();
			move |id, _, res, message| errors.borrow_mut().push((id, res, message.to_owned()))
		})
		.register();
	watched.roundtrip(DEADLINE).unwrap();

	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let clients = Rc::new(RefCell::new(Vec::new()));
	let _globals = registry
		.add_listener_local()
		.global({
			let clients = clients.clone();
			move |global| {
				if global.type_ == ObjectType::Client {
					clients.borrow_mut().push(global.to_owned());
				}
			}
		})
		.register();
	core.roundtrip(DEADLINE).unwrap();

	// Only the bound client's info names its properties, as moq-audio needs to match a process.
	let infos = Rc::new(RefCell::new(Vec::new()));
	let permissions = Rc::new(RefCell::new(Vec::new()));
	let bound: Vec<_> = clients
		.borrow()
		.iter()
		.map(|global| {
			let client: Client = registry.bind(global).unwrap();
			let listener = client
				.add_listener_local()
				.info({
					let infos = infos.clone();
					move |info| {
						let prop = |key| info.props().and_then(|props| props.get(key)).map(str::to_owned);
						if let Some(value) = prop("kodecs.watched") {
							infos.borrow_mut().push((info.id(), value, prop("pipewire.sec.pid")));
						}
					}
				})
				.permissions({
					let permissions = permissions.clone();
					move |_, entries| {
						permissions
							.borrow_mut()
							.extend(entries.iter().map(|entry| (entry.id(), entry.permission_flags())));
					}
				})
				.register();
			(global.id, client, listener)
		})
		.collect();
	core.roundtrip(DEADLINE).unwrap();
	let pid = Some(std::process::id().to_string());
	let id = match infos.take().as_slice() {
		[(id, value, sec_pid)] if value == "before" && *sec_pid == pid => *id,
		infos => panic!("{infos:?}"),
	};
	let client = &bound.iter().find(|(global, _, _)| *global == id).unwrap().1;

	client
		.update_properties(properties! { "kodecs.watched" => "after" }.dict())
		.unwrap();
	core.roundtrip(DEADLINE).unwrap();
	assert_eq!(infos.take(), [(id, "after".to_owned(), pid)]);

	// Two entries prove the array and its length reach C intact, both ways.
	let read = PermissionFlags::R;
	let call = PermissionFlags::R | PermissionFlags::X;
	client
		.update_permissions(&[Permission::new(PW_ID_CORE, call), Permission::new(id, read)])
		.unwrap();
	client.get_permissions(0, u32::MAX).unwrap();
	core.roundtrip(DEADLINE).unwrap();
	let permissions = permissions.take();
	assert!(permissions.contains(&(PW_ID_CORE, call)), "{permissions:?}");
	assert!(permissions.contains(&(id, read)), "{permissions:?}");

	assert!(matches!(
		client.error(PW_ID_CORE, -libc::EIO, "kodecs\0error"),
		Err(Error::InteriorNul)
	));
	client.error(id, -libc::EIO, "kodecs error").unwrap();
	core.roundtrip(DEADLINE).unwrap();
	watched.roundtrip(DEADLINE).unwrap();
	// It arrives on the watched connection's own proxy for that global, not under the global id.
	assert_eq!(
		*errors.borrow(),
		[(crate::sys::PW_ID_CLIENT, -libc::EIO, "kodecs error".to_owned())]
	);
}

/// moq-audio drops a client and its listener from the graph its own events change.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn client_drops_in_its_own_callback() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let owner = Rc::new(RefCell::new(None));
	let events = Rc::new(RefCell::new(Vec::new()));
	let destroyed = Rc::new(RefCell::new(None));
	let _globals = registry
		.add_listener_local()
		.global({
			let registry = registry.downgrade();
			let (owner, events, destroyed) = (owner.clone(), events.clone(), destroyed.clone());
			move |global| {
				if global.type_ != ObjectType::Client || destroyed.borrow().is_some() {
					return;
				}
				let client: Client = registry.upgrade().unwrap().bind(global).unwrap();
				*destroyed.borrow_mut() = Some(
					client
						.upcast_ref()
						.add_listener_local()
						.destroy({
							let events = events.clone();
							move || events.borrow_mut().push("destroyed")
						})
						.register(),
				);
				let listener = client
					.add_listener_local()
					.info({
						let (owner, events) = (Rc::downgrade(&owner), events.clone());
						move |_| {
							let owned = owner.upgrade().unwrap().borrow_mut().take();
							assert!(owned.is_some(), "a dropped listener ran");
							drop(owned);
							events.borrow_mut().push("returned");
						}
					})
					.register();
				*owner.borrow_mut() = Some((client, listener));
			}
		})
		.register();
	// The first round trip announces the client, the second answers its bind.
	core.roundtrip(DEADLINE).unwrap();
	core.roundtrip(DEADLINE).unwrap();
	assert_eq!(*events.borrow(), ["returned", "destroyed"]);
}

/// The daemon refuses a link between missing nodes on its proxy, not on the core.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn refused_link_reports_its_error() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let link: Link = core
		.create_object(
			"link-factory",
			&properties! { *keys::LINK_OUTPUT_NODE => "4096", *keys::LINK_INPUT_NODE => "4097" },
		)
		.unwrap();
	let errors = Rc::new(RefCell::new(Vec::new()));
	let _errors = link
		.upcast_ref()
		.add_listener_local()
		.error({
			let errors = errors.clone();
			move |_, res, _| errors.borrow_mut().push(res)
		})
		.register();
	core.roundtrip(DEADLINE).unwrap();
	assert_eq!(*errors.borrow(), [-libc::EINVAL]);
}

thread_local! {
	// Callback environments dropped so far on this test's thread.
	static DROPPED: Cell<u32> = const { Cell::new(0) };
}

/// Counts its drop in [`DROPPED`], read without touching the environment that held it.
struct Canary;

impl Drop for Canary {
	fn drop(&mut self) {
		DROPPED.set(DROPPED.get() + 1);
	}
}

/// Drop the handle in `slot` from its own callback, returning whether the callback's
/// environment survived until the callback returned.
fn drop_self<T>(slot: &RefCell<Option<T>>) -> bool {
	let before = DROPPED.get();
	drop(slot.borrow_mut().take());
	DROPPED.get() == before
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn callbacks_drop_their_own_listener() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let registry = core.get_registry_rc().unwrap();
	let survived = Rc::new(RefCell::new(Vec::new()));

	let registry_slot = Rc::new(RefCell::new(None));
	*registry_slot.borrow_mut() = Some(
		registry
			.add_listener_local()
			.global({
				let (slot, survived, canary) = (Rc::downgrade(&registry_slot), survived.clone(), Canary);
				move |_| {
					let _ = &canary;
					if let Some(slot) = slot.upgrade() {
						survived.borrow_mut().push(("registry", drop_self(&slot)));
					}
				}
			})
			.register(),
	);

	let core_slot = Rc::new(RefCell::new(None));
	*core_slot.borrow_mut() = Some(
		core.add_listener_local()
			.done({
				let (slot, survived, canary) = (Rc::downgrade(&core_slot), survived.clone(), Canary);
				move |_, _| {
					let _ = &canary;
					if let Some(slot) = slot.upgrade() {
						survived.borrow_mut().push(("core", drop_self(&slot)));
					}
				}
			})
			.register(),
	);

	let stream = InputStream::new(
		core.clone(),
		"kodecs-self-drop",
		properties! { *keys::MEDIA_TYPE => "Video" },
	)
	.unwrap();
	let stream_slot = Rc::new(RefCell::new(None));
	*stream_slot.borrow_mut() = Some(
		stream
			.add_listener_local()
			.state_changed({
				let (slot, survived, canary) = (Rc::downgrade(&stream_slot), survived.clone(), Canary);
				move |_, _, _| {
					let _ = &canary;
					if let Some(slot) = slot.upgrade() {
						survived.borrow_mut().push(("stream", drop_self(&slot)));
					}
				}
			})
			.register(),
	);
	// Connecting enters the connecting state from inside this call.
	let video = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	stream
		.connect(Connect {
			params: &[&video],
			..Default::default()
		})
		.unwrap();

	core.roundtrip(DEADLINE).unwrap();

	// A leaked loop lets the timer own its source.
	let leaked = leak_main_loop(&mainloop);
	let timer_slot = Rc::new(RefCell::new(None));
	let timer = leaked.loop_().add_timer({
		let (slot, survived, canary) = (Rc::downgrade(&timer_slot), survived.clone(), Canary);
		move |_| {
			let _ = &canary;
			if let Some(slot) = slot.upgrade() {
				survived.borrow_mut().push(("timer", drop_self(&slot)));
				leaked.quit();
			}
		}
	});
	timer
		.update_timer(Some(Duration::from_millis(1)), None)
		.into_result()
		.unwrap();
	*timer_slot.borrow_mut() = Some(timer);
	run(&mainloop);
	let mut survived = survived.take();
	survived.sort();
	assert_eq!(
		survived,
		[("core", true), ("registry", true), ("stream", true), ("timer", true)]
	);
	assert_eq!(DROPPED.get(), 4);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn stream_listener_outlives_its_stream() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let stream = InputStream::new(core, "kodecs-outlived", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let listener = stream.add_listener_local().drained(|_| ()).register();
	assert!(listener.linked());
	drop(stream);
	// Destroying the stream unlinked the hook, so dropping the listener leaves the freed list alone.
	assert!(!listener.linked());
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn destroy_callbacks_cannot_change_the_stream() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let stream = InputStream::new(core, "kodecs-destroyed", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let refused = Rc::new(RefCell::new(Vec::new()));
	let _listener = stream
		.add_listener_local()
		.state_changed({
			let refused = refused.clone();
			move |stream, _, new| {
				if new == StreamState::Unconnected {
					refused.borrow_mut().push([
						errno(stream.update_params(&[])),
						errno(stream.set_active(true)),
						errno(stream.set_error(-libc::EIO, "destroying")),
					]);
				}
			}
		})
		.register();
	stream.connect(Connect::default()).unwrap();
	assert!(refused.borrow().is_empty());
	drop(stream);
	assert_eq!(*refused.borrow(), [[Some(libc::EBUSY); 3]]);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn unconnected_stream_has_no_node() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let video = properties! { *keys::MEDIA_TYPE => "Video" };
	assert!(matches!(
		InputStream::new(core.clone(), "kodecs\0unconnected", video.clone()),
		Err(Error::InteriorNul)
	));
	assert!(matches!(
		core.create_object::<Link>("link\0factory", &video),
		Err(Error::InteriorNul)
	));
	let stream = InputStream::new(core, "kodecs-unconnected", video).unwrap();
	// Shared owners can put the stream in error, but not with a message C cannot hold.
	assert!(matches!(
		stream.set_error(-libc::EIO, "kodecs\0error"),
		Err(Error::InteriorNul)
	));
	assert_eq!(errno(stream.set_error(libc::EIO, "positive")), Some(libc::EINVAL));
	let unconnected = |stream: &InputStream| {
		assert!(!stream.is_driving());
		assert_eq!(errno(stream.trigger_process()), Some(libc::ENOTCONN));
		// libpipewire 0.3 dereferences the missing node for both.
		assert_eq!(errno(stream.flush(false)), Some(libc::ENOTCONN));
		assert_eq!(errno(stream.set_control(0, &[])), Some(libc::ENOTCONN));
	};
	unconnected(&stream);

	// PipeWire's realtime flag is refused before it creates a node.
	let realtime = StreamFlags::from_bits_retain(crate::sys::PW_STREAM_FLAG_RT_PROCESS);
	assert!(matches!(
		stream.connect(Connect {
			flags: realtime,
			..Default::default()
		}),
		Err(Error::UnsupportedFlags)
	));
	unconnected(&stream);

	stream
		.connect(Connect {
			flags: StreamFlags::DRIVER,
			..Default::default()
		})
		.unwrap();
	// Before 1.1 a stream drives only once its node runs.
	assert_eq!(stream.is_driving(), node_loops());
	// libpipewire 0.3 would build a second node over the first.
	assert_eq!(
		errno(stream.connect(Connect {
			flags: StreamFlags::DRIVER,
			..Default::default()
		})),
		Some(libc::EBUSY)
	);
	stream.disconnect().unwrap();
	unconnected(&stream);

	// A data loop would run the `!Send` process callback on its own thread.
	let core = connect(&daemon, &context);
	let realtime = InputStream::new(
		core,
		"kodecs-data-loop",
		properties! { *keys::MEDIA_TYPE => "Video", "node.loop.class" => "data.rt" },
	)
	.unwrap();
	let reconnect = Rc::new(Cell::new(None));
	let _listener = realtime
		.add_listener_local()
		.state_changed({
			let reconnect = reconnect.clone();
			move |stream, _, new| {
				if new == StreamState::Unconnected {
					reconnect.set(errno(stream.connect(Connect::default())));
				}
			}
		})
		.register();
	let result = realtime.connect(Connect::default());
	if node_loops() {
		assert_eq!(errno(result), Some(libc::ENOTSUP));
		assert_eq!(reconnect.get(), Some(libc::EBUSY));
		unconnected(&realtime);
	} else {
		result.unwrap();
	}
}

/// Client configuration that puts one stream's node on a data loop, through `node.rules`,
/// which changes the node's properties but not the stream's.
const NODE_RULES: &str = r#"
node.rules = [
	{
		matches = [ { node.name = "kodecs-node-rules" } ]
		actions = { update-props = { node.loop.class = "data.rt" } }
	}
]
"#;

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn node_rules_data_loop_is_refused() {
	let (daemon, mainloop, _) = setup();
	std::fs::write(daemon.dir.join("kodecs-client.conf"), NODE_RULES).unwrap();
	let context = ContextRc::new(
		&mainloop,
		Some(properties! {
			"config.override.prefix" => daemon.dir.to_str().unwrap(),
			"config.override.name" => "kodecs-client.conf",
		}),
	)
	.unwrap();
	let core = connect(&daemon, &context);
	// libpipewire applies `node.rules` before picking the loop only when it builds an adapter,
	// which takes a raw audio or video format.
	let format = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	let stream = |name| {
		let properties = properties! { *keys::MEDIA_TYPE => "Video", *keys::NODE_NAME => name };
		let stream = InputStream::new(core.clone(), name, properties).unwrap();
		let result = stream.connect(Connect {
			params: &[&format],
			..Default::default()
		});
		(stream, result)
	};

	// The rule matches only its own node.
	let (main, result) = stream("kodecs-main-loop");
	result.unwrap();
	main.disconnect().unwrap();

	let (rules, result) = stream("kodecs-node-rules");
	if node_loops() {
		assert_eq!(rules.properties().get("node.loop.class"), Some("main"));
		assert_eq!(errno(result), Some(libc::ENOTSUP));
		assert!(!rules.is_driving());
		assert_eq!(errno(rules.flush(false)), Some(libc::ENOTCONN));
	} else {
		// Before 1.1 every node runs on the main loop.
		result.unwrap();
	}
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn properties_are_snapshots() {
	let (daemon, _mainloop, context) = setup();
	// Each value is long enough that a freed copy loses its first bytes to the allocator.
	const OLD: &str = "kodecs-snapshot-old-value";
	context.update_properties(properties! { "kodecs.snapshot" => OLD }.dict());
	let props = context.properties();
	let value = props.get("kodecs.snapshot").unwrap();
	context.update_properties(properties! { "kodecs.snapshot" => "kodecs-snapshot-new-value" }.dict());
	assert_eq!(value, OLD);
	assert_eq!(
		context.properties().get("kodecs.snapshot"),
		Some("kodecs-snapshot-new-value")
	);

	// Connecting overwrites `node.async`.
	let core = connect(&daemon, &context);
	let stream = InputStream::new(
		core,
		"kodecs-snapshot",
		properties! { *keys::MEDIA_TYPE => "Video", "node.async" => OLD },
	)
	.unwrap();
	let props = stream.properties();
	let value = props.get("node.async").unwrap();
	stream.connect(Connect::default()).unwrap();
	assert_eq!(value, OLD);
	// Before 1.1 connecting leaves it alone.
	let connected = if node_loops() { "true" } else { OLD };
	assert_eq!(stream.properties().get("node.async"), Some(connected));
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn owners_dropped_in_callbacks() {
	let (daemon, mainloop, context) = setup();

	// A core event drops the last owners of its core and their context.
	let core = connect(&daemon, &context);
	let owners = Rc::new(RefCell::new(Some((core.clone(), context))));
	let pending = core.sync(0).unwrap();
	let _core_listener = core
		.add_listener_local()
		.done({
			let (owners, mainloop) = (owners.clone(), mainloop.downgrade());
			move |id, seq| {
				if id == PW_ID_CORE && seq == pending {
					drop(owners.borrow_mut().take());
					mainloop.upgrade().unwrap().quit();
				}
			}
		})
		.register();
	drop(core);
	run(&mainloop);
	assert!(owners.borrow().is_none());

	// A stream event drops the last owner of its stream, which owns the last core and context.
	let context = ContextRc::new(&mainloop, None).unwrap();
	let core = connect(&daemon, &context);
	drop(context);
	let stream = InputStream::new(core, "kodecs-dropped", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let owner = Rc::new(RefCell::new(None));
	// Whether the listener was still linked after the drop, which destroying the stream undoes.
	let linked = Rc::new(Cell::new(None));
	let stream_listener: Rc<OnceCell<StreamListener<Input>>> = Rc::default();
	let registered = stream
		.add_listener_local()
		.state_changed({
			let (owner, linked, listener, mainloop) = (
				owner.clone(),
				linked.clone(),
				Rc::downgrade(&stream_listener),
				mainloop.downgrade(),
			);
			move |stream, _, new| {
				if new == StreamState::Paused {
					drop(owner.borrow_mut().take());
					// The stream lives until this callback returns.
					linked.set(Some(listener.upgrade().unwrap().get().unwrap().linked()));
					assert_eq!(stream.name(), "kodecs-dropped");
					mainloop.upgrade().unwrap().quit();
				}
			}
		})
		.register();
	assert!(stream_listener.set(registered).is_ok());
	stream.connect(Connect::default()).unwrap();
	*owner.borrow_mut() = Some(stream);
	run(&mainloop);
	assert_eq!(linked.get(), Some(true));
	// The loop destroyed the stream once its callback returned, unlinking its listener.
	assert!(!stream_listener.get().unwrap().linked());
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn disconnect_during_connect_is_refused() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let stream = InputStream::new(core, "kodecs-reentrant", properties! { *keys::MEDIA_TYPE => "Video" }).unwrap();
	let refused = Rc::new(RefCell::new(Vec::new()));
	let _listener = stream
		.add_listener_local()
		.state_changed({
			let refused = refused.clone();
			move |stream, _, new| {
				// `connect` emits this before it builds the node it goes on to use.
				if new == StreamState::Connecting {
					refused.borrow_mut().push(errno(stream.disconnect()));
				}
			}
		})
		.register();
	stream
		.connect(Connect {
			flags: StreamFlags::DRIVER,
			..Default::default()
		})
		.unwrap();
	assert_eq!(*refused.borrow(), [Some(libc::EBUSY)]);
	// Before 1.1 a stream drives only once its node runs.
	assert_eq!(stream.is_driving(), node_loops());
	stream.disconnect().unwrap();
	assert!(!stream.is_driving());
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn roundtrip_leaves_a_quit_for_run() {
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let answered = Rc::new(Cell::new(0));
	let _listener = core
		.add_listener_local()
		.done({
			let (answered, mainloop) = (answered.clone(), mainloop.downgrade());
			move |_, _| {
				answered.set(answered.get() + 1);
				mainloop.upgrade().unwrap().quit();
			}
		})
		.register();
	core.sync(0).unwrap();
	core.roundtrip(DEADLINE).unwrap();
	assert_eq!(answered.get(), 2);
	run(&mainloop);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn roundtrip_reports_a_stuck_or_lost_daemon() {
	let (daemon, _mainloop, context) = setup();
	let core = connect(&daemon, &context);
	core.roundtrip(DEADLINE).unwrap();

	let signal = |signal| {
		// SAFETY: signals only the daemon this test spawned and has not reaped.
		assert_eq!(unsafe { libc::kill(daemon.child.id() as libc::pid_t, signal) }, 0);
	};
	signal(libc::SIGSTOP);
	let timeout = Duration::from_millis(20);
	let start = Instant::now();
	assert!(matches!(core.roundtrip(timeout), Err(Error::Timeout)));
	assert!(start.elapsed() >= timeout);
	signal(libc::SIGCONT);
	core.roundtrip(DEADLINE).unwrap();

	drop(daemon);
	let lost = core.roundtrip(DEADLINE).unwrap_err();
	assert!(
		matches!(lost, Error::Core { res, .. } if res == -libc::EPIPE),
		"{lost:?}"
	);
}

/// On libpipewire 1.0 a stream's node runs on a data thread, which asks the main loop to call
/// `process`. This thread waits for each request outside the loop, when that data thread would
/// call it itself if nobody owned the loop. Later releases run the node on the main loop.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn process_waits_for_the_owner_thread() {
	const FRAMES: usize = 50;
	let (daemon, mainloop, context) = setup();
	let core = connect(&daemon, &context);
	let video = properties! { *keys::MEDIA_TYPE => "Video" };
	let source = OutputStream::new(core.clone(), "kodecs-source", video.clone()).unwrap();
	let sink = InputStream::new(core.clone(), "kodecs-sink", video).unwrap();
	let owner = std::thread::current().id();
	let received = Rc::new(Cell::new(0));
	let _source = source
		.add_listener_local()
		.process(move |stream| {
			// `trigger_process` can call this directly.
			assert_eq!(std::thread::current().id(), owner);
			if let Some(mut buffer) = stream.dequeue_buffer() {
				*buffer.chunk_mut(0).unwrap().size_mut() = FRAME;
			}
		})
		.register();
	let _sink = sink
		.add_listener_local()
		.process({
			let received = received.clone();
			move |stream| {
				assert_eq!(std::thread::current().id(), owner);
				if stream.dequeue_buffer().is_some() {
					received.set(received.get() + 1);
				}
			}
		})
		.register();
	let format = video_format(VideoFormat::BGRx, Value::Rectangle(SIZE));
	let options = Connect {
		flags: StreamFlags::MAP_BUFFERS,
		params: &[&format],
		..Default::default()
	};
	source
		.connect(Connect {
			flags: options.flags | StreamFlags::DRIVER,
			..options
		})
		.unwrap();
	sink.connect(options).unwrap();

	let start = Instant::now();
	let mut link = None;
	while received.get() < FRAMES {
		let left = DEADLINE.checked_sub(start.elapsed()).expect("timed out");
		let ready = |state| matches!(state, StreamState::Paused | StreamState::Streaming);
		if link.is_none() && ready(source.state()) && ready(sink.state()) {
			let properties = properties! {
				"link.output.node" => source.node_id().to_string(),
				"link.input.node" => sink.node_id().to_string(),
			};
			link = Some(core.create_object::<Link>("link-factory", &properties).unwrap());
		}
		if source.state() == StreamState::Streaming {
			source.trigger_process().unwrap();
		}
		// Wait outside the loop, as an application does between iterations.
		let mut poll = libc::pollfd {
			fd: mainloop.loop_().fd().as_raw_fd(),
			events: libc::POLLIN,
			revents: 0,
		};
		// SAFETY: polls one live pollfd.
		unsafe { libc::poll(&raw mut poll, 1, left.as_millis() as libc::c_int) };
		mainloop.loop_().iterate(Timeout::None).unwrap();
	}
}
