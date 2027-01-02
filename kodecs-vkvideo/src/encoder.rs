use crate::codec::{Planned, Stream};
use crate::device::Inner;
use crate::resources::{Buffer, Command, Image};
use crate::session::{Encode, Session};
use crate::{Applied, Config, Device, Error, Nv12Frame, api, check, convert, unsupported};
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

/// A Vulkan Video encoder of one stream, whose pictures come out in the order they went in.
///
/// Dropping it waits for the pictures being encoded.
pub struct Encoder {
	// Dropping drains the jobs before the pipeline and session they use go.
	jobs: Vec<Job>,
	/// Portable per-slot phase and timeline state, parallel to `jobs`.
	slots: Vec<api::JobSlot>,
	/// What a flush drained.
	ready: VecDeque<EncodedFrame>,
	#[cfg(unix)]
	pipeline: Option<Pipeline>,
	session: Session,
	/// As it is once every submitted picture is encoded.
	stream: Stream,
	/// Portable job-slot, GOP, rate-control, and failure state machine.
	scheduler: api::EncoderScheduler,
	config: Config,
	applied: Applied,
	device: Device,
}

#[derive(Clone, Copy)]
enum Source<'a> {
	Nv12(Nv12Frame<'a>),
	#[cfg(unix)]
	External(&'a Arc<Import>),
}

fn schedule_error(error: api::ScheduleError, max_bitrate: u64) -> Error {
	match error {
		api::ScheduleError::InvalidDepth => unsupported("queue depth must be at least 1"),
		api::ScheduleError::Failed => Error::Failed,
		api::ScheduleError::TimelineExhausted => unsupported("encode timeline exhausted"),
		api::ScheduleError::QueueFull => Error::QueueFull,
		api::ScheduleError::BitrateExceedsMax => unsupported(format!(
			"the device and the stream's level allow up to {max_bitrate} bits per second"
		)),
	}
}

impl Encoder {
	/// Default number of submitted frames that may wait for [`receive`](Self::receive).
	///
	/// Callers can override this per session with [`Config::queue_depth`] or
	/// [`Config::with_queue_depth`].
	pub const MAX_IN_FLIGHT: usize = 2;

	/// Opens an encoder on `device`, which many can share.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if the device was not opened for the codec, cannot encode the
	/// configuration, or cannot satisfy [`Config::queue_depth`]; [`Error::Allocation`] if host
	/// storage for the queue cannot be reserved before allocating Vulkan objects.
	pub fn new(device: &Device, config: Config) -> Result<Self, Error> {
		config.validate()?;
		if !device.encodes(config.codec) {
			return Err(unsupported(format!("the device was not opened for {:?}", config.codec)));
		}
		let depth = config.queue_depth.get();
		let mut jobs = Vec::new();
		let mut slots = Vec::new();
		let mut ready = VecDeque::new();
		let (session, stream) = Session::new(&device.0, &config, || {
			jobs.try_reserve_exact(depth)?;
			slots.try_reserve_exact(depth)?;
			ready.try_reserve_exact(depth)?;
			Ok(())
		})?;
		let desired_rate = api::Rate {
			bitrate: config.rate_control.bitrate.get(),
			fps_num: config.framerate.numerator.get(),
			fps_den: config.framerate.denominator.get(),
			gop: config.gop.get(),
			min_qp: session.qp.min(),
			max_qp: session.qp.max(),
		};
		let scheduler = api::EncoderScheduler::new(depth, desired_rate, session.max_bitrate)
			.map_err(|e| schedule_error(e, session.max_bitrate))?;
		for _ in 0..depth {
			jobs.push(Job::new(&session)?);
			slots.push(api::JobSlot::idle());
		}
		Ok(Self {
			jobs,
			slots,
			ready,
			#[cfg(unix)]
			pipeline: None,
			applied: Applied {
				coded_width: session.coded.width,
				coded_height: session.coded.height,
				level: session.level,
				max_bitrate: session.max_bitrate,
				qp: session.qp,
			},
			session,
			stream,
			scheduler,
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

	/// Copies a CPU NV12 frame of the configured size and starts encoding it. Its access unit comes
	/// back with `timestamp` unchanged. `keyframe` asks for an IDR picture here, which starts a new
	/// GOP, and otherwise the configured GOP decides.
	///
	/// # Errors
	///
	/// [`Error::QueueFull`] if [`Config::queue_depth`] frames wait to be received,
	/// [`Error::InvalidFrame`] if a plane is too short, and [`Error::Failed`] after an earlier
	/// picture failed.
	pub fn submit_nv12(&mut self, frame: Nv12Frame<'_>, timestamp: u64, keyframe: bool) -> Result<(), Error> {
		frame.validate(self.config.width.get(), self.config.height.get())?;
		self.submit(Source::Nv12(frame), timestamp, keyframe)
	}

	/// Encodes a CPU NV12 frame and waits for its access unit.
	///
	/// # Errors
	///
	/// As [`submit_nv12`](Self::submit_nv12), with [`Error::QueueFull`] if any submitted frame has
	/// yet to be received.
	pub fn encode_nv12(&mut self, frame: Nv12Frame<'_>, timestamp: u64, keyframe: bool) -> Result<EncodedFrame, Error> {
		self.expect_empty()?;
		self.submit_nv12(frame, timestamp, keyframe)?;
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
	pub fn submit_imported(&mut self, image: &ImportedImage, timestamp: u64, keyframe: bool) -> Result<(), Error> {
		self.submit(
			Source::External(image.readable(&self.session.device)?),
			timestamp,
			keyframe,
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
		keyframe: bool,
	) -> Result<EncodedFrame, Error> {
		self.expect_empty()?;
		if let Some(it) = handoff {
			api::HandoffState::check_pair(it.ready, it.complete)
				.map_err(|_| Error::InvalidFrame("a handoff completes after it is ready".into()))?;
		}
		image.acquire(handoff.map(|it| it.ready))?;
		let submitted = self.submit_imported(image, timestamp, keyframe);
		let released = image.release(handoff.map(|it| it.complete));
		submitted?;
		let frame = self.receive_submitted();
		if let Err(error) = released {
			self.scheduler.mark_failed();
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
		match self
			.scheduler
			.begin_receive(&self.slots)
			.map_err(|e| schedule_error(e, self.session.max_bitrate))?
		{
			api::ReceiveAction::TakeReady => Ok(Some(self.ready.pop_front().expect("scheduler tracks ready count"))),
			api::ReceiveAction::Empty => Ok(None),
			api::ReceiveAction::ReadJob {
				job_index,
				timestamp,
				keyframe,
			} => {
				let (idle, frame) = self.jobs[job_index].read(&self.session.headers, timestamp, keyframe);
				self.scheduler
					.finish_read(&mut self.slots, job_index, idle, frame.is_ok());
				frame.map(Some)
			}
		}
	}

	/// Waits for every submitted frame, whose access units [`receive`](Self::receive) then returns
	/// at once.
	///
	/// # Errors
	///
	/// As [`receive`](Self::receive).
	pub fn flush(&mut self) -> Result<(), Error> {
		while let Some((job_index, timestamp, keyframe)) = self
			.scheduler
			.begin_flush_step(&self.slots)
			.map_err(|e| schedule_error(e, self.session.max_bitrate))?
		{
			let (idle, frame) = self.jobs[job_index].read(&self.session.headers, timestamp, keyframe);
			self.scheduler
				.finish_flush_step(&mut self.slots, job_index, idle, frame.is_ok());
			self.ready.push_back(frame?);
		}
		Ok(())
	}

	/// Changes the target bitrate, from the next submitted frame on.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] above [`Applied::max_bitrate`], which changes nothing.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU64) -> Result<(), Error> {
		self.scheduler
			.set_bitrate(bitrate.get())
			.map_err(|e| schedule_error(e, self.session.max_bitrate))?;
		self.config.rate_control.bitrate = bitrate;
		Ok(())
	}

	fn expect_empty(&self) -> Result<(), Error> {
		self.scheduler
			.expect_empty()
			.map_err(|e| schedule_error(e, self.session.max_bitrate))
	}

	fn receive_submitted(&mut self) -> Result<EncodedFrame, Error> {
		self.receive().map(|frame| frame.expect("a frame was just submitted"))
	}

	fn submit(&mut self, source: Source<'_>, timestamp: u64, keyframe: bool) -> Result<(), Error> {
		let plan = self
			.scheduler
			.plan_submit(&self.slots, keyframe)
			.map_err(|e| schedule_error(e, self.session.max_bitrate))?;
		let planned = self.stream.plan(plan.idr)?;

		let job = &mut self.jobs[plan.job_index];
		job.wait(plan.wait_phase, plan.wait_timeline)?;
		self.scheduler.mark_job_idle(&mut self.slots, plan.job_index);
		job.fill(
			&self.session,
			#[cfg(unix)]
			&mut self.pipeline,
			&self.config,
			source,
		)?;
		job.record_encode(&self.session, &planned, plan.applied_rate, plan.desired_rate)?;
		let filled_value = plan.signal_timeline;
		job.submit(
			#[cfg(unix)]
			source,
			filled_value,
			|| {
				self.scheduler
					.mark_filled(&mut self.slots, plan.job_index, filled_value);
			},
		)?;
		self.scheduler
			.commit_submit(&mut self.slots, plan.job_index, timestamp, plan.idr);
		self.stream.commit(planned);
		Ok(())
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		// Drain every submission before destroying any handles. Job::drop cannot
		// wait on its own because only the scheduler knows the submission phase.
		for (index, job) in self.jobs.iter_mut().enumerate() {
			let (phase, timeline) = self.scheduler.job_phase(&self.slots, index);
			job.drain(phase, timeline);
			self.scheduler.mark_job_idle(&mut self.slots, index);
		}
	}
}

impl std::fmt::Debug for Encoder {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Encoder")
			.field("device", &self.device)
			.field("config", &self.config)
			.field("applied", &self.applied)
			.field("in_flight", &self.scheduler.in_flight())
			.finish_non_exhaustive()
	}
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
	fence: vk::Fence,
	query: vk::QueryPool,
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
			fence: vk::Fence::null(),
			query: vk::QueryPool::null(),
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
					staging.write(|out| {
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
				// SAFETY: the job is idle, and the image was acquired on the compute queue in
				// `GENERAL` layout. Submitting keeps it alive.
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
		picture: &Planned,
		applied: Option<api::Rate>,
		desired: api::Rate,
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
				.record(picture);
			})
		}
	}

	/// Submits both commands, the encode waiting for the fill of `source`.
	fn submit(
		&mut self,
		#[cfg(unix)] source: Source<'_>,
		filled_value: u64,
		on_filled: impl FnOnce(),
	) -> Result<(), Error> {
		let device = &self.device;
		let filled = (self.timeline, filled_value);
		// SAFETY: both commands were just recorded, and the job keeps what they use until it waits
		// for them.
		unsafe {
			check("reset a fence", device.raw.reset_fences(&[self.fence]))?;
			device
				.compute
				.submit(device, self.fill.raw, None, Some(filled), vk::Fence::null())?;
			on_filled();
			// The fill reads the image from here on, even if submitting the encode fails.
			#[cfg(unix)]
			if let Source::External(import) = source {
				self.external = Some(import.clone());
			}
			device
				.video
				.submit(device, self.encode.raw, Some(filled), None, self.fence)?;
		}
		Ok(())
	}

	/// Blocks until nothing the job submitted is pending.
	fn wait(&mut self, phase: api::JobPhase, timeline_value: u64) -> Result<(), Error> {
		let api = &self.device.raw;
		match phase {
			api::JobPhase::Idle => {}
			api::JobPhase::Filled => {
				let info = vk::SemaphoreWaitInfo::default()
					.semaphores(std::slice::from_ref(&self.timeline))
					.values(std::slice::from_ref(&timeline_value));
				// SAFETY: the semaphore is live, and a submitted fill signals the value.
				check("wait for a copy", unsafe { api.wait_semaphores(&info, u64::MAX) })?;
			}
			api::JobPhase::Encoding { .. } => {
				// SAFETY: the fence is live, and a submitted encode signals it.
				check("wait for an encode", unsafe {
					api.wait_for_fences(&[self.fence], true, u64::MAX)
				})?;
			}
		}
		#[cfg(unix)]
		{
			self.external = None;
		}
		Ok(())
	}

	fn read(&mut self, headers: &[u8], timestamp: u64, keyframe: bool) -> (bool, Result<EncodedFrame, Error>) {
		if let Err(error) = self.wait(api::JobPhase::Encoding { timestamp, keyframe }, 0) {
			return (false, Err(error));
		}
		(true, self.read_feedback(headers, timestamp, keyframe))
	}

	fn read_feedback(&mut self, headers: &[u8], timestamp: u64, keyframe: bool) -> Result<EncodedFrame, Error> {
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
		let (offset, len) = api::check_encode_feedback(
			offset,
			size,
			status as i32,
			vk::QueryResultStatusKHR::COMPLETE.as_raw(),
			self.output.size,
			isize::MAX as u64,
		)
		.map_err(|error| match error {
			api::FeedbackError::Status(status) => Error::EncodeStatus { status },
			api::FeedbackError::OutOfBounds => unsupported(format!(
				"{size} bytes at {offset} are not within a buffer of {}",
				self.output.size
			)),
			api::FeedbackError::ExceedsAddressSpace => {
				unsupported(format!("a mapping of {size} bytes exceeds the address space"))
			}
		})?;
		let headers = if keyframe { headers } else { &[] };
		// SAFETY: the encode has finished and made its writes available to the host, the driver
		// reports the range it wrote, and the buffer is host-visible and coherent.
		let payload = unsafe {
			self.output
				.read(offset, len as u64, |picture| [headers, picture].concat())
		}?;
		Ok(EncodedFrame {
			timestamp,
			payload: payload.into(),
			keyframe,
		})
	}

	/// Waits as [`wait`](Self::wait) does, or failing that for the queues.
	fn drain(&mut self, phase: api::JobPhase, timeline_value: u64) {
		if let Err(error) = self.wait(phase, timeline_value) {
			tracing::warn!(%error, "Vulkan encode did not drain");
			self.device.compute.wait_idle(&self.device);
			self.device.video.wait_idle(&self.device);
		}
	}
}

impl Drop for Job {
	fn drop(&mut self) {
		let api = &self.device.raw;
		// SAFETY: `Encoder::drop` drained every job, or `Job::new` failed before submitting work.
		unsafe {
			api.destroy_query_pool(self.query, None);
			api.destroy_fence(self.fence, None);
			api.destroy_semaphore(self.timeline, None);
		}
	}
}
