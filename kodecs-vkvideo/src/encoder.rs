use crate::codec::{Picture, Rate, Stream};
use crate::device::Inner;
use crate::resources::{Buffer, Command, Image};
use crate::session::{Encode, Session};
use crate::{Applied, Config, Device, Error, Nv12Frame, check, convert, unsupported};
#[cfg(unix)]
use crate::{ImportedImage, Timeline, convert::Conversion, convert::Pipeline, import::Import};
use ash::vk;
use bytes::Bytes;
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::sync::Arc;

/// An encoded Annex B access unit.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncodedFrame {
	/// The timestamp the frame was submitted with.
	pub timestamp: u64,
	/// Annex B access-unit bytes, which begin with the parameter sets for a keyframe.
	pub payload: Bytes,
	/// Whether this access unit is an IDR picture.
	pub keyframe: bool,
}

/// Whether a picture must be an IDR picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Force {
	/// Follow the configured GOP.
	#[default]
	None,
	/// Encode an IDR picture, which starts a new GOP.
	Keyframe,
}

/// A Vulkan Video encoder of one stream, whose pictures come out in the order they went in.
///
/// Dropping it waits for the pictures being encoded.
pub struct Encoder {
	// Dropping drains the jobs before the pipeline and session they use go.
	jobs: Vec<Job>,
	/// The jobs being encoded, oldest first.
	pending: VecDeque<usize>,
	/// What a flush drained.
	ready: VecDeque<EncodedFrame>,
	#[cfg(unix)]
	pipeline: Option<Pipeline>,
	session: Session,
	/// As it is once every submitted picture is encoded.
	stream: Stream,
	/// The rate control the last submitted picture left the session with.
	applied_rate: Option<Rate>,
	desired_rate: Rate,
	/// Pictures since the last IDR picture.
	since_idr: u32,
	failed: bool,
	config: Config,
	applied: Applied,
	device: Device,
}

enum Source<'a> {
	Nv12(Nv12Frame<'a>),
	#[cfg(unix)]
	External(&'a Arc<Import>),
}

impl Encoder {
	/// How many submitted frames may wait for [`receive`](Self::receive).
	pub const MAX_IN_FLIGHT: usize = 2;

	/// Opens an encoder on `device`, which many can share.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if the device was not opened for the codec, or cannot encode the
	/// configuration.
	pub fn new(device: &Device, config: Config) -> Result<Self, Error> {
		config.validate()?;
		if !device.encodes(config.codec) {
			return Err(unsupported(format!("the device was not opened for {:?}", config.codec)));
		}
		let (session, stream) = Session::new(&device.0, &config)?;
		let jobs = (0..Self::MAX_IN_FLIGHT)
			.map(|_| Job::new(&session))
			.collect::<Result<_, _>>()?;
		Ok(Self {
			jobs,
			pending: VecDeque::with_capacity(Self::MAX_IN_FLIGHT),
			ready: VecDeque::new(),
			#[cfg(unix)]
			pipeline: None,
			applied: Applied {
				coded_width: session.coded.width,
				coded_height: session.coded.height,
				level: session.level,
				max_bitrate: session.max_bitrate,
				qp: session.qp,
			},
			desired_rate: Rate {
				bitrate: config.rate_control.bitrate.get(),
				framerate: config.framerate,
				gop: config.gop.get(),
				qp: session.qp,
			},
			session,
			stream,
			applied_rate: None,
			since_idr: 0,
			failed: false,
			config,
			device: device.clone(),
		})
	}

	/// The configuration, whose bitrate follows [`set_bitrate`](Self::set_bitrate).
	pub const fn config(&self) -> &Config {
		&self.config
	}

	/// What the encoder settled on with its device.
	pub const fn applied(&self) -> &Applied {
		&self.applied
	}

	/// The device it encodes on.
	pub const fn device(&self) -> &Device {
		&self.device
	}

	/// The Annex B parameter sets, which every keyframe also begins with.
	pub fn parameter_sets(&self) -> Bytes {
		self.session.headers.clone()
	}

	/// Copies a CPU NV12 frame of the configured size and starts encoding it.
	///
	/// # Errors
	///
	/// [`Error::QueueFull`] if [`MAX_IN_FLIGHT`](Self::MAX_IN_FLIGHT) frames wait to be received,
	/// [`Error::InvalidFrame`] if a plane is too short, and [`Error::Failed`] after an earlier
	/// picture failed.
	pub fn submit_nv12(&mut self, frame: Nv12Frame<'_>, timestamp: u64, force: Force) -> Result<(), Error> {
		frame.validate(self.config.width.get(), self.config.height.get())?;
		self.submit(Source::Nv12(frame), timestamp, force)
	}

	/// Encodes a CPU NV12 frame and waits for its access unit.
	///
	/// # Errors
	///
	/// As [`submit_nv12`](Self::submit_nv12), with [`Error::QueueFull`] if any submitted frame has
	/// yet to be received.
	pub fn encode_nv12(&mut self, frame: Nv12Frame<'_>, timestamp: u64, force: Force) -> Result<EncodedFrame, Error> {
		self.expect_empty()?;
		self.submit_nv12(frame, timestamp, force)?;
		self.receive_submitted()
	}

	/// Converts an [acquired](ImportedImage::acquire) external image to NV12, scaled to the
	/// configured size, and starts encoding it. It may be released as soon as this returns.
	///
	/// # Errors
	///
	/// As [`submit_nv12`](Self::submit_nv12), with [`Error::InvalidFrame`] if the image is not
	/// acquired or was imported on another device.
	#[cfg(unix)]
	pub fn submit_imported(&mut self, image: &ImportedImage, timestamp: u64, force: Force) -> Result<(), Error> {
		self.submit(
			Source::External(image.readable(&self.session.device)?),
			timestamp,
			force,
		)
	}

	/// Acquires, encodes, and releases an external image, and waits for its access unit.
	/// `handoff` is given exactly when the image was imported with a timeline.
	///
	/// # Errors
	///
	/// As [`encode_nv12`](Self::encode_nv12). The image goes back to its producer once acquired,
	/// even if encoding it fails.
	#[cfg(unix)]
	pub fn encode_external(
		&mut self,
		image: &mut ImportedImage,
		handoff: Option<Timeline>,
		timestamp: u64,
		force: Force,
	) -> Result<EncodedFrame, Error> {
		self.expect_empty()?;
		if handoff.is_some_and(|it| it.complete <= it.ready) {
			return Err(Error::InvalidFrame("a handoff completes after it is ready".into()));
		}
		image.acquire(handoff.map(|it| it.ready))?;
		let submitted = self.submit_imported(image, timestamp, force);
		let released = image.release(handoff.map(|it| it.complete));
		submitted?;
		let frame = self.receive_submitted();
		if let Err(error) = released {
			self.failed = true;
			return Err(error);
		}
		frame
	}

	/// Waits for the oldest submitted frame and takes its access unit, or returns `None` if there
	/// is none. This can also wait for an external image producer while the image handoff is being
	/// dropped.
	///
	/// # Errors
	///
	/// Any failure to encode it. As later pictures may predict from it, everything after then fails
	/// with [`Error::Failed`].
	pub fn receive(&mut self) -> Result<Option<EncodedFrame>, Error> {
		match self.ready.pop_front() {
			Some(frame) => Ok(Some(frame)),
			None => self.read(),
		}
	}

	/// Waits for every submitted frame, whose access units [`receive`](Self::receive) then returns
	/// at once.
	///
	/// # Errors
	///
	/// As [`receive`](Self::receive).
	pub fn flush(&mut self) -> Result<(), Error> {
		while let Some(frame) = self.read()? {
			self.ready.push_back(frame);
		}
		Ok(())
	}

	/// Changes the target bitrate, from the next submitted frame on.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] above [`Applied::max_bitrate`], which changes nothing.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU64) -> Result<(), Error> {
		if bitrate.get() > self.session.max_bitrate {
			return Err(unsupported(format!(
				"the device and the stream's level allow up to {} bits per second",
				self.session.max_bitrate
			)));
		}
		self.config.rate_control.bitrate = bitrate;
		self.desired_rate.bitrate = bitrate.get();
		Ok(())
	}

	fn expect_empty(&self) -> Result<(), Error> {
		if self.pending.is_empty() && self.ready.is_empty() {
			Ok(())
		} else {
			Err(Error::QueueFull)
		}
	}

	fn receive_submitted(&mut self) -> Result<EncodedFrame, Error> {
		self.receive().map(|frame| frame.expect("a frame was just submitted"))
	}

	fn submit(&mut self, source: Source<'_>, timestamp: u64, force: Force) -> Result<(), Error> {
		if self.failed {
			return Err(Error::Failed);
		}
		if self.pending.len() + self.ready.len() >= Self::MAX_IN_FLIGHT {
			return Err(Error::QueueFull);
		}
		let index = (0..self.jobs.len())
			.find(|index| !self.pending.contains(index))
			.expect("fewer frames are pending than there are jobs");
		let idr = self.applied_rate.is_none() || force == Force::Keyframe || self.since_idr >= self.config.gop.get();
		let (picture, next) = self.stream.next(idr)?;

		let job = &mut self.jobs[index];
		job.wait()?;
		job.fill(
			&self.session,
			#[cfg(unix)]
			&mut self.pipeline,
			&self.config,
			source,
		)?;
		job.record_encode(
			&self.session,
			&self.stream,
			&picture,
			self.applied_rate,
			self.desired_rate,
		)?;
		job.submit(timestamp, idr)?;
		self.pending.push_back(index);
		self.stream = next;
		self.applied_rate = Some(self.desired_rate);
		self.since_idr = if idr { 1 } else { self.since_idr + 1 };
		Ok(())
	}

	/// Waits for the oldest job and reads what it encoded.
	fn read(&mut self) -> Result<Option<EncodedFrame>, Error> {
		if self.failed {
			return Err(Error::Failed);
		}
		let Some(index) = self.pending.pop_front() else {
			return Ok(None);
		};
		let frame = self.jobs[index].read(&self.session.headers);
		self.failed = frame.is_err();
		frame.map(Some)
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		// The jobs would drain themselves, but only once the others' objects started to go.
		for job in &mut self.jobs {
			job.drain();
		}
	}
}

impl std::fmt::Debug for Encoder {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Encoder")
			.field("device", &self.device)
			.field("config", &self.config)
			.field("applied", &self.applied)
			.field("in_flight", &(self.pending.len() + self.ready.len()))
			.finish_non_exhaustive()
	}
}

/// What a job last submitted.
#[derive(Clone, Copy)]
enum Phase {
	Idle,
	/// The input image, whose timeline signals. Encoding it was not submitted.
	Filled,
	/// The encode as well, whose fence signals.
	Encoding {
		timestamp: u64,
		keyframe: bool,
	},
}

/// The resources one picture uses from its input to its bitstream.
struct Job {
	device: Arc<Inner>,
	fill: Command,
	encode: Command,
	input: Image,
	output: Buffer,
	/// Holds a CPU frame, made for the first one.
	staging: Option<Buffer>,
	/// Holds a converted image, made for the first one.
	#[cfg(unix)]
	conversion: Option<Conversion>,
	/// The external image being read.
	#[cfg(unix)]
	external: Option<Arc<Import>>,
	/// Orders the encode after the fill.
	timeline: vk::Semaphore,
	filled: u64,
	fence: vk::Fence,
	query: vk::QueryPool,
	phase: Phase,
}

impl Job {
	fn new(session: &Session) -> Result<Self, Error> {
		let device = &session.device;
		let mut job = Self {
			device: device.clone(),
			fill: Command::new(device, device.compute.family)?,
			encode: Command::new(device, device.video.family)?,
			input: session.input()?,
			output: session.bitstream()?,
			staging: None,
			#[cfg(unix)]
			conversion: None,
			#[cfg(unix)]
			external: None,
			timeline: vk::Semaphore::null(),
			filled: 0,
			fence: vk::Fence::null(),
			query: vk::QueryPool::null(),
			phase: Phase::Idle,
		};
		let mut kind = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
		// SAFETY: the device enabled timeline semaphores, and the job owns what it creates.
		unsafe {
			job.timeline = check(
				"create a semaphore",
				device
					.raw
					.create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut kind), None),
			)?;
			job.fence = check(
				"create a fence",
				device.raw.create_fence(&vk::FenceCreateInfo::default(), None),
			)?;
		}
		job.query = session.query()?;
		Ok(job)
	}

	/// Records what puts `source` in the input image. The job is idle.
	fn fill(
		&mut self,
		session: &Session,
		#[cfg(unix)] pipeline: &mut Option<Pipeline>,
		config: &Config,
		source: Source<'_>,
	) -> Result<(), Error> {
		let coded = session.coded;
		let visible = (config.width.get(), config.height.get());
		match source {
			Source::Nv12(frame) => {
				let staging = match &mut self.staging {
					Some(staging) => staging,
					staging => {
						let coherent = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
						let info = vk::BufferCreateInfo::default()
							.size(convert::packed_size(coded))
							.usage(vk::BufferUsageFlags::TRANSFER_SRC);
						staging.insert(Buffer::new(&self.device, &info, &[coherent])?)
					}
				};
				// SAFETY: the job is idle, and the buffer host-visible and coherent. Submitting makes
				// the host's writes available to the copy.
				unsafe {
					staging.map(|out| {
						frame.copy_padded(
							(visible.0 as usize, visible.1 as usize),
							(coded.width as usize, coded.height as usize),
							out,
						);
					})?;
					self.fill
						.record(|command| convert::copy(&self.device, command, staging, None, &self.input, coded))
				}
			}
			#[cfg(unix)]
			Source::External(import) => {
				let pipeline = match pipeline {
					Some(pipeline) => pipeline,
					pipeline => pipeline.insert(Pipeline::new(&self.device, visible, coded, config.color)?),
				};
				let conversion = match &self.conversion {
					Some(conversion) => conversion,
					None => self.conversion.insert(pipeline.conversion()?),
				};
				self.external = Some(import.clone());
				// SAFETY: the job is idle and now keeps the image alive, which was acquired on the
				// compute queue in `GENERAL` layout.
				unsafe {
					self.fill
						.record(|command| pipeline.record(command, conversion, &import.image, &self.input))
				}
			}
		}
	}

	/// Records the encode of the input image. The job is idle.
	fn record_encode(
		&mut self,
		session: &Session,
		stream: &Stream,
		picture: &Picture,
		applied: Option<Rate>,
		desired: Rate,
	) -> Result<(), Error> {
		// SAFETY: the job is idle. The video queue runs pictures in the order they are submitted, so
		// the one before this left `applied` and this one's reference.
		unsafe {
			self.encode.record(|command| {
				Encode {
					session,
					command,
					input: &self.input,
					output: &self.output,
					query: self.query,
					applied,
					desired,
				}
				.record(stream, picture);
			})
		}
	}

	/// Submits both commands, the encode waiting for the fill.
	fn submit(&mut self, timestamp: u64, keyframe: bool) -> Result<(), Error> {
		let device = &self.device;
		let filled = (self.timeline, self.filled + 1);
		// SAFETY: both commands were just recorded, and the job keeps what they use until it waits
		// for them.
		unsafe {
			check("reset a fence", device.raw.reset_fences(&[self.fence]))?;
			device
				.compute
				.submit(device, self.fill.raw, None, Some(filled), vk::Fence::null())?;
			self.filled = filled.1;
			self.phase = Phase::Filled;
			device
				.video
				.submit(device, self.encode.raw, Some(filled), None, self.fence)?;
		}
		self.phase = Phase::Encoding { timestamp, keyframe };
		Ok(())
	}

	/// Blocks until nothing the job submitted is pending.
	fn wait(&mut self) -> Result<(), Error> {
		let api = &self.device.raw;
		match self.phase {
			Phase::Idle => {}
			Phase::Filled => {
				let info = vk::SemaphoreWaitInfo::default()
					.semaphores(std::slice::from_ref(&self.timeline))
					.values(std::slice::from_ref(&self.filled));
				// SAFETY: the semaphore is live, and a submitted fill signals the value.
				check("wait for a copy", unsafe { api.wait_semaphores(&info, u64::MAX) })?;
			}
			Phase::Encoding { .. } => {
				// SAFETY: the fence is live, and a submitted encode signals it.
				check("wait for an encode", unsafe {
					api.wait_for_fences(&[self.fence], true, u64::MAX)
				})?;
			}
		}
		self.phase = Phase::Idle;
		#[cfg(unix)]
		{
			self.external = None;
		}
		Ok(())
	}

	fn read(&mut self, headers: &[u8]) -> Result<EncodedFrame, Error> {
		let Phase::Encoding { timestamp, keyframe } = self.phase else {
			unreachable!("only submitted jobs are pending");
		};
		self.wait()?;
		// The offset and size, in the order of their feedback bits, then the status.
		let mut results = [[0u32; 3]];
		// SAFETY: the query's encode has finished.
		check("read encode feedback", unsafe {
			self.device.raw.get_query_pool_results(
				self.query,
				0,
				&mut results,
				vk::QueryResultFlags::WAIT | vk::QueryResultFlags::WITH_STATUS_KHR,
			)
		})?;
		let [[offset, size, status]] = results;
		if status as i32 != vk::QueryResultStatusKHR::COMPLETE.as_raw() {
			return Err(Error::EncodeStatus { status: status as i32 });
		}
		let headers = if keyframe { headers } else { &[] };
		let (start, size) = (offset as usize, size as usize);
		// SAFETY: the encode has finished and made its writes available to the host, and the buffer
		// is host-visible and coherent.
		let payload = unsafe {
			self.output.map(|bytes| {
				let picture = bytes.get(start..)?.get(..size).filter(|it| !it.is_empty())?;
				let mut payload = Vec::with_capacity(headers.len() + size);
				payload.extend_from_slice(headers);
				payload.extend_from_slice(picture);
				Some(payload)
			})
		}?;
		let payload = payload.ok_or_else(|| unsupported("the driver reported bytes outside the bitstream buffer"))?;
		Ok(EncodedFrame {
			timestamp,
			payload: payload.into(),
			keyframe,
		})
	}

	/// Waits as [`wait`](Self::wait) does, or failing that for the queues.
	fn drain(&mut self) {
		if let Err(error) = self.wait() {
			tracing::warn!(%error, "Vulkan encode did not drain");
			self.device.compute.wait_idle(&self.device);
			self.device.video.wait_idle(&self.device);
			self.phase = Phase::Idle;
		}
	}
}

impl Drop for Job {
	fn drop(&mut self) {
		self.drain();
		let api = &self.device.raw;
		// SAFETY: the job's work has finished.
		unsafe {
			api.destroy_query_pool(self.query, None);
			api.destroy_fence(self.fence, None);
			api.destroy_semaphore(self.timeline, None);
		}
	}
}
