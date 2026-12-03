use super::*;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SocketOptions {
	pub connect: Connect,
	pub session: Session,
	pub encryption: Encryption,
	pub sender: Sender,
	pub receiver: Receiver,
}

impl Validation for SocketOptions {
	type Error = OptionsError;

	fn is_valid(&self) -> Result<(), Self::Error> {
		self.connect.is_valid()?;
		self.session.is_valid()?;
		self.encryption.is_valid()?;
		self.sender.is_valid()?;
		self.receiver.is_valid()?;
		self.is_valid_composite()
	}
}

impl SocketOptions {
	fn is_valid_composite(&self) -> Result<(), OptionsError> {
		// There is a restriction that the receiver buffer size (SRTO_RCVBUF) must not be greater than
		// SRTO_FC (#700). Therefore, it is recommended to set the value of SRTO_FC first, and then the
		// value of SRTO_RCVBUF.
		let flow_bytes = ByteCount(
			self.sender
				.flow_control_window_size
				.0
				.saturating_mul(self.session.max_segment_size.0),
		);
		if self.receiver.buffer_size > flow_bytes {
			return Err(OptionsError::ReceiveBufferTooLarge {
				buffer: self.receiver.buffer_size,
				max_segment: self.session.max_segment_size,
				flow_control_window: self.sender.flow_control_window_size,
			});
		}

		if self.connect.udp_recv_buffer_size > flow_bytes {
			return Err(OptionsError::UdpReceiveBufferTooLarge {
				udp_buffer: self.connect.udp_recv_buffer_size,
				max_segment: self.session.max_segment_size,
				flow_control_window: self.sender.flow_control_window_size,
			});
		}

		if self.connect.udp_send_buffer_size > flow_bytes {
			return Err(OptionsError::UdpSenderBufferTooLarge {
				udp_buffer: self.connect.udp_send_buffer_size,
				max_segment: self.session.max_segment_size,
				flow_control_window: self.sender.flow_control_window_size,
			});
		}

		Ok(())
	}
}

#[cfg(test)]
mod test {
	use super::*;

	/// Options with these buffers and a 1500-byte MSS over a 10,000-packet flow window.
	fn buffers(udp_recv: u64, udp_send: u64) -> SocketOptions {
		let mut options = SocketOptions::default();
		options.connect.udp_recv_buffer_size = ByteCount(udp_recv);
		options.connect.udp_send_buffer_size = ByteCount(udp_send);
		options.session.max_segment_size = PacketSize(1500);
		options.sender.flow_control_window_size = PacketCount(10_000);
		options
	}

	#[test]
	fn udp_buffers_fit_the_flow_window() {
		let window = 1500 * 10_000;
		assert_eq!(buffers(window, window).is_valid(), Ok(()));
		assert_eq!(
			buffers(window + 1, window).is_valid(),
			Err(OptionsError::UdpReceiveBufferTooLarge {
				udp_buffer: ByteCount(window + 1),
				max_segment: PacketSize(1500),
				flow_control_window: PacketCount(10_000),
			})
		);
		assert_eq!(
			buffers(window, window + 1).is_valid(),
			Err(OptionsError::UdpSenderBufferTooLarge {
				udp_buffer: ByteCount(window + 1),
				max_segment: PacketSize(1500),
				flow_control_window: PacketCount(10_000),
			})
		);
	}

	/// libsrt's default sender buffer, which holds a keyframe rather than wedging behind it.
	#[test]
	fn default_send_buffer_is_libsrts() {
		let settings = crate::settings::ConnInitSettings::try_from(SocketOptions::default()).unwrap();
		assert_eq!(settings.send_buffer_size, PacketCount(8192));
	}
}
