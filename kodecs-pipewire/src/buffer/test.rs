//! Buffers from a producer that allocates its own memory, through a private daemon.

use std::{
	cell::{Cell, RefCell},
	collections::HashMap,
	fs::File,
	os::{
		fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
		unix::fs::FileExt,
	},
	rc::Rc,
	time::{Duration, Instant},
};

use super::Lease;
use crate::{
	context::ContextRc,
	core::CoreRc,
	keys,
	link::Link,
	loop_::Timeout,
	main_loop::MainLoopRc,
	properties::properties,
	spa::{
		self,
		buffer::{
			DataFlags, DataType,
			meta::{MetaType, MetaVideoCrop},
		},
		param::{ParamBuffers, ParamMeta, ParamType, video::VideoFormat},
		pod::{Object, PodBuf, Property, Value},
		utils::{Id, Point, Rectangle, Region, SpaTypes},
	},
	stream::{
		Connect, Direction, Input, InputStream, Output, OutputStream, Stream, StreamFlags, StreamListener, StreamState,
	},
	tests::{DEADLINE, Daemon, connect, setup, video_format},
};

const LARGE: Rectangle = Rectangle { width: 64, height: 64 };
const SMALL: Rectangle = Rectangle { width: 32, height: 32 };
const CROP: Region = Region {
	position: Point { x: 2, y: 4 },
	size: Rectangle { width: 16, height: 8 },
};
const BUFFERS: usize = 4;

fn frame_size(size: Rectangle) -> u32 {
	// udmabuf shares whole pages.
	(size.width * size.height * 4).next_multiple_of(4096)
}

/// The memory behind one of the producer's planes.
struct Memory {
	/// Pages the producer writes.
	pages: File,
	/// What it shares: the same pages, or a DMA-BUF over them.
	shared: OwnedFd,
}

type Allocate = fn(u32) -> Memory;

fn memfd(size: u32) -> Memory {
	// SAFETY: memfd_create reads a C string, and its result is a new descriptor.
	let pages = unsafe {
		let fd = libc::memfd_create(c"kodecs-frame".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
		assert!(fd >= 0, "{}", std::io::Error::last_os_error());
		File::from_raw_fd(fd)
	};
	pages.set_len(size.into()).unwrap();
	let shared = pages.try_clone().unwrap().into();
	Memory { pages, shared }
}

/// A DMA-BUF over a memfd's pages, from `linux/udmabuf.h`.
fn udmabuf(size: u32) -> Memory {
	#[repr(C)]
	struct Create {
		memfd: u32,
		flags: u32,
		offset: u64,
		size: u64,
	}
	const CREATE: libc::c_ulong = 0x4018_7542;
	const CLOEXEC: u32 = 1;

	let device = File::options()
		.read(true)
		.write(true)
		.open("/dev/udmabuf")
		.expect("open /dev/udmabuf");
	let memory = memfd(size);
	let create = Create {
		memfd: memory.pages.as_raw_fd() as u32,
		flags: CLOEXEC,
		offset: 0,
		size: size.into(),
	};
	// SAFETY: seals a live memfd, then reads one live `Create`, returning a new descriptor.
	let shared = unsafe {
		let sealed = libc::fcntl(memory.pages.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK);
		assert_eq!(sealed, 0, "{}", std::io::Error::last_os_error());
		let fd = libc::ioctl(device.as_raw_fd(), CREATE as _, &raw const create);
		assert!(fd >= 0, "{}", std::io::Error::last_os_error());
		OwnedFd::from_raw_fd(fd)
	};
	Memory { shared, ..memory }
}

/// The first byte of the memory behind a descriptor, which a DMA-BUF only gives through a mapping.
fn first_byte(fd: BorrowedFd<'_>) -> u8 {
	// SAFETY: maps one page of a live descriptor, reads it, and unmaps it once.
	unsafe {
		let page = libc::mmap(
			std::ptr::null_mut(),
			4096,
			libc::PROT_READ,
			libc::MAP_SHARED,
			fd.as_raw_fd(),
			0,
		);
		assert_ne!(page, libc::MAP_FAILED, "{}", std::io::Error::last_os_error());
		let byte = page.cast::<u8>().read_volatile();
		libc::munmap(page, 4096);
		byte
	}
}

fn object(type_: SpaTypes, id: ParamType, properties: Vec<Property>) -> PodBuf {
	PodBuf::new(&Value::Object(Object {
		type_: type_.as_raw(),
		id: id.as_raw(),
		properties,
	}))
	.unwrap()
}

/// What either stream answers a format with: the buffers it takes, each with a crop.
fn params(kind: DataType, size: u32) -> [PodBuf; 2] {
	[
		object(
			SpaTypes::ObjectParamBuffers,
			ParamType::Buffers,
			vec![
				Property::new(ParamBuffers::Buffers.as_raw(), Value::Int(BUFFERS as i32)),
				Property::new(ParamBuffers::Blocks.as_raw(), Value::Int(1)),
				Property::new(ParamBuffers::Size.as_raw(), Value::Int(size as i32)),
				Property::new(ParamBuffers::DataType.as_raw(), Value::Int(1 << kind.as_raw())),
			],
		),
		object(
			SpaTypes::ObjectParamMeta,
			ParamType::Meta,
			vec![
				Property::new(ParamMeta::Type.as_raw(), Value::Id(Id(MetaType::VideoCrop.as_raw()))),
				Property::new(ParamMeta::Size.as_raw(), Value::Int(size_of::<MetaVideoCrop>() as i32)),
			],
		),
	]
}

/// What the sink does with the next frame.
#[derive(Clone, Copy, PartialEq)]
enum Take {
	/// Lease it into [`Sink::leases`].
	Lease,
	/// Leak the borrow.
	Forget,
	/// Queue it straight back.
	Return,
}

/// What the sink's callbacks see.
struct Sink {
	take: Cell<Take>,
	leases: RefCell<Vec<Lease>>,
	/// Completed graph cycles, including those with no frame.
	cycles: Cell<usize>,
	frames: Cell<usize>,
	/// The first byte of the last frame.
	last: Cell<u8>,
	/// The buffers it has now, and those PipeWire has taken from it.
	buffers: Cell<usize>,
	removed: Cell<usize>,
}

/// A producer and consumer linked through a private daemon.
struct Rig {
	source: OutputStream,
	sink: Option<InputStream>,
	seen: Rc<Sink>,
	_listeners: (StreamListener<Output>, StreamListener<Input>),
	link: Option<Link>,
	core: CoreRc,
	_context: ContextRc,
	mainloop: MainLoopRc,
	_daemon: Daemon,
}

impl Rig {
	/// Link streams sharing `kind` memory, returning once a frame arrives.
	fn new(kind: DataType, allocate: Allocate, flags: StreamFlags) -> Self {
		Self::with_sink(kind, allocate, flags, |_| {})
	}

	fn with_sink(
		kind: DataType,
		allocate: Allocate,
		flags: StreamFlags,
		configure: impl FnOnce(&mut crate::properties::PropertiesBox),
	) -> Self {
		let (daemon, mainloop, context) = setup();
		let core = connect(&daemon, &context);
		let mut video = properties! { *keys::MEDIA_TYPE => "Video" };
		let source = OutputStream::new(core.clone(), "kodecs-allocator", video.clone()).unwrap();
		configure(&mut video);
		let sink = InputStream::new(core.clone(), "kodecs-importer", video).unwrap();
		let seen = Rc::new(Sink {
			take: Cell::new(Take::Return),
			leases: RefCell::default(),
			cycles: Cell::new(0),
			frames: Cell::new(0),
			last: Cell::new(0),
			buffers: Cell::new(0),
			removed: Cell::new(0),
		});
		// The memory behind each of the source's buffers, and the size of its next one.
		let memory = Rc::new(RefCell::new(HashMap::new()));
		let size = Rc::new(Cell::new(0));

		fn answer<D: Direction>(
			kind: DataType,
			stream: &Stream<D>,
			id: ParamType,
			param: Option<&spa::pod::Pod>,
		) -> Option<u32> {
			let param = param.filter(|_| id == ParamType::Format)?;
			let mut info = spa::param::video::VideoInfoRaw::new();
			info.parse(param).unwrap();
			let size = frame_size(info.size());
			let params = params(kind, size);
			stream.update_params(&params.each_ref().map(|param| &**param)).unwrap();
			Some(size)
		}
		let source_listener = source
			.add_listener_local()
			.param_changed({
				let size = size.clone();
				move |stream, id, param| {
					if let Some(new) = answer(kind, stream, id, param) {
						size.set(new);
					}
				}
			})
			.add_buffer({
				let memory = memory.clone();
				move |_, buffer| {
					let allocated = allocate(size.get());
					// SAFETY: with `ALLOC_BUFFERS` the application fills in each new buffer's planes
					// here. PipeWire allocated its crop, which both streams asked for.
					unsafe {
						let spa = (*buffer).buffer;
						assert_eq!((*spa).n_datas, 1);
						let data = &mut *(*spa).datas;
						data.type_ = kind.as_raw();
						data.flags = (DataFlags::READWRITE | DataFlags::MAPPABLE).bits();
						data.fd = allocated.shared.as_raw_fd().into();
						data.mapoffset = 0;
						data.maxsize = size.get();
						data.data = std::ptr::null_mut();
						let metas = std::slice::from_raw_parts((*spa).metas, (*spa).n_metas as usize);
						let crop = metas
							.iter()
							.find(|meta| meta.type_ == MetaType::VideoCrop.as_raw())
							.expect("a crop");
						crop.data.cast::<MetaVideoCrop>().write(MetaVideoCrop { region: CROP });
					}
					memory.borrow_mut().insert(buffer, allocated);
				}
			})
			.remove_raw_buffer({
				let memory = memory.clone();
				move |_, buffer| drop(memory.borrow_mut().remove(&buffer))
			})
			.process({
				let frame = Cell::new(0u8);
				move |stream| {
					let Some(mut buffer) = stream.dequeue_buffer() else {
						return;
					};
					frame.set(frame.get().wrapping_add(1).max(1));
					let memory = memory.borrow();
					let pages = &memory[&buffer.buf.as_ptr()].pages;
					pages.write_all_at(&[frame.get()], 0).unwrap();
					*buffer.chunk_mut(0).unwrap().size_mut() = buffer.datas()[0].max_size();
				}
			})
			.register();
		let sink_listener = sink
			.add_listener_local()
			.param_changed(move |stream, id, param| {
				answer(kind, stream, id, param);
			})
			.state_changed(|_, _, new| assert!(!matches!(new, StreamState::Error(_)), "{new:?}"))
			.trigger_done({
				let seen = seen.clone();
				move || seen.cycles.set(seen.cycles.get() + 1)
			})
			.add_buffer({
				let seen = seen.clone();
				move |_, _| seen.buffers.set(seen.buffers.get() + 1)
			})
			.remove_buffer({
				let seen = seen.clone();
				move |_| {
					seen.buffers.set(seen.buffers.get() - 1);
					seen.removed.set(seen.removed.get() + 1);
				}
			})
			.process({
				let seen = seen.clone();
				move |stream| {
					let Some(buffer) = stream.dequeue_buffer() else {
						return;
					};
					assert_eq!(buffer.crop(), Some(CROP));
					assert_eq!(
						buffer.metadata(MetaType::VideoCrop).map(<[u8]>::len),
						Some(size_of::<MetaVideoCrop>())
					);
					assert!(buffer.metadata(MetaType::Cursor).is_none());
					let [data] = buffer.datas() else {
						panic!("{:?}", buffer.datas());
					};
					assert_eq!(data.type_(), kind);
					let byte = first_byte(data.fd().expect("a descriptor"));
					assert_eq!(
						data.data().map(|bytes| bytes[0]),
						flags.contains(StreamFlags::MAP_BUFFERS).then_some(byte)
					);
					seen.last.set(byte);
					seen.frames.set(seen.frames.get() + 1);
					match seen.take.get() {
						Take::Lease => seen.leases.borrow_mut().push(buffer.lease().unwrap()),
						Take::Forget => std::mem::forget(buffer),
						Take::Return => {}
					}
				}
			})
			.register();

		let format = video_format(VideoFormat::BGRx, Value::Rectangle(LARGE));
		source
			.connect(Connect {
				flags: StreamFlags::ALLOC_BUFFERS,
				params: &[&format],
				..Default::default()
			})
			.unwrap();
		let mut rig = Self {
			source,
			sink: Some(sink),
			seen,
			_listeners: (source_listener, sink_listener),
			link: None,
			core,
			_context: context,
			mainloop,
			_daemon: daemon,
		};
		rig.connect_sink(flags);
		rig.next_frame();
		assert_eq!(rig.seen.buffers.get(), BUFFERS);
		rig
	}

	/// Connect the sink, and link the source to it.
	fn connect_sink(&mut self, flags: StreamFlags) {
		let sizes = Value::Choice(spa::pod::ChoiceValue::Rectangle(spa::utils::Choice(
			spa::utils::ChoiceFlags::empty(),
			spa::utils::ChoiceEnum::Range {
				default: LARGE,
				min: Rectangle { width: 1, height: 1 },
				max: LARGE,
			},
		)));
		let format = video_format(VideoFormat::BGRx, sizes);
		let sink = self.sink.as_ref().unwrap();
		sink.connect(Connect {
			flags: flags | StreamFlags::DRIVER,
			params: &[&format],
			..Default::default()
		})
		.unwrap();
		let ready = |state| matches!(state, StreamState::Paused | StreamState::Streaming);
		self.wait(Instant::now() + DEADLINE, || {
			ready(self.source.state()) && ready(sink.state())
		});
		let properties = properties! {
			"link.output.node" => self.source.node_id().to_string(),
			"link.input.node" => sink.node_id().to_string(),
		};
		self.link = Some(self.core.create_object("link-factory", &properties).unwrap());
	}

	fn wait(&self, deadline: Instant, done: impl Fn() -> bool) {
		loop {
			let left = deadline.checked_duration_since(Instant::now()).expect("timed out");
			if done() {
				return;
			}
			self.mainloop.loop_().iterate(Timeout::Finite(left)).unwrap();
		}
	}

	/// Pull one cycle at a time. A returned lease can wake the loop mid-cycle. On PipeWire 1.0
	/// an output driver with no buffer can also emit `trigger_done` before the sink runs, so
	/// drive from the sink, which signals completion after processing its input.
	fn drive_until(&self, done: impl Fn(&Self) -> bool) {
		let sink = self.sink.as_ref().unwrap();
		let deadline = Instant::now() + DEADLINE;
		while !done(self) {
			self.wait(deadline, || {
				self.source.state() == StreamState::Streaming
					&& sink.state() == StreamState::Streaming
					&& sink.is_driving()
			});
			let cycles = self.seen.cycles.get();
			sink.trigger_process().unwrap();
			self.wait(deadline, || self.seen.cycles.get() > cycles);
		}
	}

	fn next_frame(&self) {
		let frames = self.seen.frames.get();
		self.drive_until(|rig| rig.seen.frames.get() > frames);
	}

	/// Lease every buffer of the current pool, leaving the producer none.
	fn lease_all(&self) -> Vec<Lease> {
		self.seen.take.set(Take::Lease);
		self.drive_until(|rig| rig.seen.leases.borrow().len() == BUFFERS);
		self.assert_starved();
		self.seen.leases.take()
	}

	/// Complete graph cycles at the sink without receiving another frame.
	fn assert_starved(&self) {
		let (frames, cycles) = (self.seen.frames.get(), self.seen.cycles.get());
		self.drive_until(|rig| rig.seen.cycles.get() >= cycles + 4 * BUFFERS);
		assert_eq!(self.seen.frames.get(), frames, "a leased buffer was reused");
	}
}

/// Leases hold their frames, dropping them on another thread gives them back, and one that
/// outlives a renegotiation, a disconnect, or the stream gives back nothing.
fn leases(kind: DataType, allocate: Allocate, flags: StreamFlags) {
	let mut rig = Rig::new(kind, allocate, flags);
	let mut held = rig.lease_all();
	assert_eq!(held.len(), BUFFERS);
	let newest = rig.seen.last.get();
	let bytes: Vec<u8> = held
		.iter()
		.map(|lease| first_byte(lease.planes()[0].fd().unwrap()))
		.collect();
	assert_eq!(bytes.last(), Some(&newest));
	// Four frames in four buffers.
	assert!(bytes.windows(2).all(|pair| pair[0] != pair[1]), "{bytes:?}");
	let plane = &held[0].planes()[0];
	assert_eq!(plane.type_(), kind);
	assert_eq!(plane.max_size(), frame_size(LARGE));
	assert_eq!(plane.chunk().unwrap().size(), frame_size(LARGE));

	// Each buffer dropped on another thread brings exactly one more frame.
	for _ in 0..2 * BUFFERS {
		let lease = held.remove(0);
		std::thread::spawn(move || drop(lease)).join().unwrap();
		rig.next_frame();
		rig.assert_starved();
		held.append(&mut rig.seen.leases.borrow_mut());
		assert_eq!(held.len(), BUFFERS);
	}

	// Renegotiate with every buffer leased.
	let removed = rig.seen.removed.get();
	let small = video_format(VideoFormat::BGRx, Value::Rectangle(SMALL));
	rig.source.update_params(&[&small]).unwrap();
	// Wait for the replacement pool before driving the graph again.
	rig.wait(Instant::now() + DEADLINE, || {
		rig.seen.removed.get() == removed + BUFFERS && rig.seen.buffers.get() == BUFFERS
	});
	let renewed = rig.lease_all();
	assert_eq!(rig.seen.removed.get(), removed + BUFFERS);
	assert_eq!(renewed[0].planes()[0].max_size(), frame_size(SMALL));
	// The new buffers reuse the old ones' addresses, so an old lease must not give one of them back.
	let stale = first_byte(held[0].planes()[0].fd().unwrap());
	assert_ne!(stale, 0);
	drop(held);
	rig.assert_starved();
	drop(renewed);
	rig.next_frame();
	rig.seen.leases.take();

	// Disconnect, then reconnect, with every buffer leased.
	let held = rig.lease_all();
	let sink = rig.sink.as_ref().unwrap();
	sink.disconnect().unwrap();
	assert_eq!(rig.seen.buffers.get(), 0);
	rig.link = None;
	rig.connect_sink(flags);
	let renewed = rig.lease_all();
	drop(held);
	rig.assert_starved();

	// Leases outlive their stream, and then their loop.
	rig.sink = None;
	let mut renewed = renewed.into_iter();
	drop(renewed.next());
	rig.mainloop.loop_().iterate(Timeout::None).unwrap();
	drop(rig);
	let lease = renewed.next().unwrap();
	assert_ne!(first_byte(lease.planes()[0].fd().unwrap()), 0);
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn shared_memory_leases() {
	leases(DataType::MemFd, memfd, StreamFlags::MAP_BUFFERS);
}

/// PipeWire passes a descriptor labelled DMA-BUF along unread, so a memfd takes the same path
/// through both processes on a host that can allocate no real one.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn labelled_dma_buf_leases() {
	leases(DataType::DmaBuf, memfd, StreamFlags::empty());
}

#[test]
#[ignore = "requires /dev/udmabuf"]
fn dma_buf_leases() {
	leases(DataType::DmaBuf, udmabuf, StreamFlags::MAP_BUFFERS);
}

/// A forgotten buffer never goes back, but no longer counts as borrowed once its callback returns.
#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn forgotten_buffer_leaves_the_rest_flowing() {
	let rig = Rig::new(DataType::MemFd, memfd, StreamFlags::MAP_BUFFERS);
	rig.seen.take.set(Take::Forget);
	rig.next_frame();
	rig.seen.take.set(Take::Return);
	let frames = rig.seen.frames.get();
	rig.drive_until(|rig| rig.seen.frames.get() >= frames + 2 * BUFFERS);
	rig.sink.as_ref().unwrap().disconnect().unwrap();
}

#[test]
#[cfg_attr(miri, ignore = "loads libpipewire, which Miri cannot run")]
fn remove_buffer_can_fire_while_streaming() {
	use std::panic::{AssertUnwindSafe, catch_unwind};

	let mut rig = Rig::with_sink(DataType::MemFd, memfd, StreamFlags::MAP_BUFFERS, |props| {
		props.insert(*keys::NODE_PAUSE_ON_IDLE, "false").unwrap();
	});
	let held = rig.lease_all();
	let sink = rig.sink.as_ref().unwrap();
	assert_eq!(sink.state(), StreamState::Streaming);
	assert_eq!(sink.pool().leased(), BUFFERS);
	let removals = Rc::new(RefCell::new(Vec::new()));
	let changed = Rc::new(Cell::new(false));
	let _listener = sink
		.add_listener_local()
		.state_changed({
			let changed = changed.clone();
			move |_, _, _| changed.set(true)
		})
		.remove_buffer({
			let removals = removals.clone();
			let core = rig.core.clone();
			move |stream| {
				let mut seen = removals.borrow_mut();
				if seen.is_empty() {
					assert!(catch_unwind(AssertUnwindSafe(|| core.loop_().iterate(Timeout::None))).is_err());
					assert!(catch_unwind(AssertUnwindSafe(|| core.roundtrip(Duration::ZERO))).is_err());
				}
				seen.push((stream.state(), stream.pool().leased()));
			}
		})
		.register();
	rig.link = None;
	rig.wait(Instant::now() + DEADLINE, || rig.seen.buffers.get() == 0);
	rig.core.roundtrip(DEADLINE).unwrap();
	assert!(!changed.get());
	assert_eq!(sink.state(), StreamState::Streaming);
	assert_eq!(
		*removals.borrow(),
		(0..BUFFERS)
			.rev()
			.map(|n| (StreamState::Streaming, n))
			.collect::<Vec<_>>()
	);
	drop(held);
}
