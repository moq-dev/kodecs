//! The client against the real `libpipewire-0.3.so.0` and a private headless daemon.

use crate::{
	context::ContextRc,
	keys,
	main_loop::MainLoopRc,
	metadata::Metadata,
	node::Node,
	permissions::PermissionFlags,
	properties::properties,
	proxy::{Proxy, ProxyT},
	registry::GlobalObject,
	spa::{
		self,
		param::{
			ParamType,
			format::{FormatProperties as F, MediaSubtype, MediaType},
			format_utils,
			video::{VideoFormat, VideoInfoRaw},
		},
		pod::{self, Object, Pod, Property, Value, serialize::PodSerializer},
		utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes, dict::DictRef},
	},
	stream::{ListenerLocalBuilder, StreamFlags, StreamRc, StreamState},
	types::ObjectType,
};
use std::{
	cell::{Cell, RefCell},
	io::{BufRead, BufReader},
	os::unix::{net::UnixStream, process::CommandExt},
	path::PathBuf,
	process::{Child, Command, Stdio},
	rc::Rc,
	sync::{
		atomic::{AtomicUsize, Ordering},
		mpsc,
	},
	time::Duration,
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
const DEADLINE: Duration = Duration::from_secs(10);

struct Daemon {
	child: Child,
	dir: PathBuf,
}

impl Daemon {
	fn start() -> Self {
		static NEXT: AtomicUsize = AtomicUsize::new(0);
		// An aborted run can leave a directory behind for a later process with the same PID,
		// so skip names that exist; `create_dir` still claims each one exclusively.
		let dir = loop {
			let dir = std::env::temp_dir().join(format!(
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
		std::fs::write(dir.join("pipewire.conf"), CONFIG).unwrap();
		let mut command = Command::new("pipewire");
		command
			// Keep the host's runtime directory, configuration, and session bus out.
			.env("XDG_RUNTIME_DIR", &dir)
			.env("PIPEWIRE_RUNTIME_DIR", &dir)
			.env("PIPEWIRE_CONFIG_DIR", &dir)
			.env("XDG_CONFIG_HOME", &dir)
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
fn run(mainloop: &MainLoopRc) {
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

fn setup() -> (Daemon, MainLoopRc, ContextRc) {
	crate::loader::load_test();
	crate::init();
	let daemon = Daemon::start();
	let mainloop = MainLoopRc::new(None).unwrap();
	let context = ContextRc::new(&mainloop, None).unwrap();
	(daemon, mainloop, context)
}

fn serialize(object: Object) -> Vec<u8> {
	PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
		.unwrap()
		.0
		.into_inner()
}

#[test]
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
				metadata.set_property(
					0,
					"default.audio.sink",
					Some("Spa:String:JSON"),
					Some(r#"{"name":"kodecs"}"#),
				);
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

/// A proxy for the link-factory objects that connect the test's streams without a session manager.
struct Link(Proxy);

impl ProxyT for Link {
	fn type_() -> ObjectType {
		ObjectType::Link
	}
	fn upcast(self) -> Proxy {
		self.0
	}
	fn upcast_ref(&self) -> &Proxy {
		&self.0
	}
	unsafe fn from_proxy_unchecked(proxy: Proxy) -> Self {
		Self(proxy)
	}
}

const SIZE: Rectangle = Rectangle { width: 64, height: 48 };
const STRIDE: u32 = SIZE.width * 4;
const FRAME: u32 = STRIDE * SIZE.height;

fn video_format(format: VideoFormat, size: Value) -> Vec<u8> {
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

fn buffers() -> Vec<u8> {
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

/// Per-stream state the listeners share with the test.
#[derive(Default)]
struct Side {
	format: Option<VideoInfoRaw>,
	streaming: bool,
	frames: u32,
}

#[test]
fn video_stream_negotiates_and_flows() {
	let (daemon, mainloop, context) = setup();
	// moq-video's path: hand over an already connected socket, as the portal does.
	let core = context
		.connect_fd_rc(UnixStream::connect(daemon.socket()).unwrap().into(), None)
		.unwrap();
	let registry = core.get_registry_rc().unwrap();
	let video = properties! { *keys::MEDIA_TYPE => "Video" };
	let source = StreamRc::new(core.clone(), "kodecs-source", video.clone()).unwrap();
	let sink = StreamRc::new(core.clone(), "kodecs-sink", video).unwrap();

	fn listen<'a>(stream: &'a StreamRc, role: &'static str) -> ListenerLocalBuilder<'a, Side> {
		stream
			.add_local_listener_with_user_data(Side::default())
			.param_changed(move |stream, side, id, param| {
				let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
					return;
				};
				assert_eq!(
					format_utils::parse_format(param).unwrap(),
					(MediaType::Video, MediaSubtype::Raw)
				);
				let mut info = VideoInfoRaw::new();
				info.parse(param).unwrap();
				side.format = Some(info);
				let buffers = buffers();
				stream
					.update_params(&mut [Pod::from_bytes(&buffers).unwrap()])
					.unwrap_or_else(|e| panic!("{role}: {e}"));
			})
			.state_changed(move |_, side, _, new| {
				assert!(!matches!(new, StreamState::Error(_)), "{role}: {new:?}");
				side.streaming = matches!(new, StreamState::Streaming);
			})
	}

	let received = Rc::new(Cell::new(None));
	let _source = listen(&source, "source")
		.process(|stream, side| {
			let Some(mut buffer) = stream.dequeue_buffer() else {
				return;
			};
			side.frames += 1;
			let data = &mut buffer.datas_mut()[0];
			data.data_mut().expect("mapped buffer").fill(side.frames as u8);
			let chunk = data.chunk_mut();
			*chunk.offset_mut() = 0;
			*chunk.size_mut() = FRAME;
			*chunk.stride_mut() = STRIDE as i32;
		})
		.register()
		.unwrap();
	let _sink = listen(&sink, "sink")
		.process({
			let received = received.clone();
			move |stream, _| {
				let Some(mut buffer) = stream.dequeue_buffer() else {
					return;
				};
				let data = &mut buffer.datas_mut()[0];
				let size = data.chunk().size() as usize;
				let bytes = &data.data().expect("mapped buffer")[..size];
				// Keep the first frame while the clock waits for the enumerated formats.
				if received.get().is_none() {
					received.set(Some((size, bytes[0], bytes.iter().all(|&b| b == bytes[0]))));
				}
			}
		})
		.register()
		.unwrap();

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
		.connect(
			Direction::Output,
			None,
			StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS,
			&mut [Pod::from_bytes(&fixed).unwrap()],
		)
		.unwrap();
	sink.connect(
		Direction::Input,
		None,
		StreamFlags::MAP_BUFFERS,
		&mut sink_offers.each_ref().map(|offer| Pod::from_bytes(offer).unwrap()),
	)
	.unwrap();

	// With no session manager, link the streams once both expose their ports, and bind
	// the source node to enumerate its formats as moq-video's camera path does. Then act
	// as the source's frame clock, triggering a cycle every frame interval until a frame
	// arrives and the enumerated formats are back.
	let offers = Rc::new(RefCell::new(Vec::new()));
	let linked = RefCell::new(None);
	let clock = mainloop.loop_().add_timer({
		let (source, sink, offers) = (source.downgrade(), sink.downgrade(), offers.clone());
		let (received, mainloop) = (received.clone(), mainloop.downgrade());
		move |_| {
			if received.get().is_some() && !offers.borrow().is_empty() {
				mainloop.upgrade().unwrap().quit();
				return;
			}
			let (source, sink) = (source.upgrade().unwrap(), sink.upgrade().unwrap());
			let paused = |stream: &StreamRc| matches!(stream.state(), StreamState::Paused | StreamState::Streaming);
			if linked.borrow().is_none() && paused(&source) && paused(&sink) {
				let link: Link = core
					.create_object(
						"link-factory",
						&properties! {
							"link.output.node" => source.node_id().to_string(),
							"link.input.node" => sink.node_id().to_string(),
						},
					)
					.unwrap();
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
				node.enum_params(0, Some(ParamType::EnumFormat), 0, u32::MAX);
				*linked.borrow_mut() = Some((link, node, listener));
			}
			if source.state() == StreamState::Streaming {
				source.trigger_process().unwrap();
			}
		}
	});
	let frame = Duration::from_millis(33);
	clock.update_timer(Some(frame), Some(frame)).into_result().unwrap();
	run(&mainloop);

	let (size, first, uniform) = received.get().unwrap();
	assert_eq!(size, FRAME as usize);
	assert!(first > 0 && uniform);
	assert_eq!(*offers.borrow(), [(VideoFormat::BGRx, SIZE)]);
}
