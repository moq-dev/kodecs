pub use super::listener::ListenerStatistics;

use std::time::Duration;

/// SRT provides a powerful set of statistical data on a socket. This data can be used to keep an eye
/// on a socket's health and track faulty behavior.
///
/// Statistics are calculated independently on each side (receiver and sender) and are not exchanged
/// between peers unless explicitly stated.
#[derive(Debug, Eq, PartialEq, Default, Clone)]
#[non_exhaustive]
pub struct SocketStatistics {
	/// The time elapsed, in milliseconds, since the SRT socket was created.
	pub elapsed_time: Duration, // msTimeStamp

	pub tx_all_packets: u64,
	pub rx_all_packets: u64,

	pub tx_all_bytes: u64,
	pub rx_all_bytes: u64,

	/// Data packets encrypted, and decrypted, on an encrypted connection.
	pub tx_encrypted_data: u64,
	pub rx_decrypted_data: u64,

	pub rx_clock_adjustments: u64,

	pub rx_ack2_errors: i64,

	/// Datagrams that did not parse as SRT packets.
	pub rx_parse_errors: u64,
	/// Packets from another address or for another socket id, and control packets a live
	/// connection has no use for, all ignored.
	pub rx_unsolicited: u64,

	/// The total number of sent DATA packets, including retransmissions ([tx_retransmit_data](#tx_retransmit_data)).
	pub tx_data: u64, // pktSentTotal

	/// The total number of received DATA packets, including retransmissions ([rx_retransmit_data](#tx_retransmit_data)).
	pub rx_data: u64, // pktRecvTotal

	/// The total number of sent *unique* DATA packets.
	///
	/// This value contains only *unique* *original* DATA packets. Retransmitted DATA packets
	/// ([tx_retransmit_data](#tx_retransmit_data)) are not taken into account.
	///
	/// This value corresponds to the number of original DATA packets sent by the SRT sender. It
	/// counts every packet sent over the network for the first time, and can be calculated as
	/// follows: `tx_unique_data = tx_data – tx_retransmit_data`. The original DATA packets are sent
	/// only once.
	pub tx_unique_data: u64, // pktSentUniqueTotal

	/// The total number of received *unique* original, retransmitted or recovered DATA packets
	/// *received in time*, *decrypted without errors* and, as a result, scheduled for delivery to
	/// the upstream application by the SRT receiver.
	///
	/// Unique means "first arrived" DATA packets. There is no difference whether a packet is
	/// original or, in case of loss, retransmitted or recovered by the packet filter. Whichever
	/// packet comes first is taken into account.
	///
	/// This statistic doesn't count
	///
	/// - duplicate packets (retransmitted or sent several times by defective hardware/software),
	/// - arrived too late packets (retransmitted or original packets arrived out of order) that
	///   were already dropped by the TLPKTDROP mechanism (see [tx_dropped_data](#tx_dropped_data)
	///   statistic),
	/// - arrived in time packets, but decrypted with errors (see [rx_decrypt_errors](#rx_decrypt_errors)
	///   statistic), and, as a result, dropped by the TLPKTDROP mechanism (see [tx_dropped_data](#tx_dropped_data)
	///   statistic).
	pub rx_unique_data: u64, // pktRecvUniqueTotal

	/// The total number of data packets considered or reported as lost at the sender side. Does not
	/// correspond to the packets detected as lost at the receiver side.
	///
	/// A packet is considered lost in two cases:
	/// 1. Sender receives a loss report (NAK) from a receiver.
	/// 2. Sender initiates retransmission after not receiving an ACK packet for a certain timeout.
	///
	/// Refer to `FASTREXMIT` and `LATEREXMIT` algorithms.
	pub tx_loss_data: u64, // pktSndLossTotal

	/// The total number of SRT DATA packets detected as presently missing (either reordered or lost)
	/// at the receiver side.
	///
	/// The detection of presently missing packets is triggered by a newly received DATA packet with
	/// the sequence number `s`. If `s` is greater than the sequence number `next_exp` of the next
	/// expected packet (`s > next_exp`), the newly arrived packet `s` is considered in-order and
	/// there is a sequence discontinuity of size `s - next_exp` associated with this packet. The
	/// presence of sequence discontinuity means that some packets of the original sequence have
	/// not yet arrived (presently missing), either reordered or lost. Once the sequence discontinuity
	/// is detected, its size `s - next_exp` is added to `rx_loss_data` statistic. Refer to
	/// [RFC 4737 - Packet Reordering Metrics](https://tools.ietf.org/html/rfc4737) for details.
	///
	/// If the packet `s` is received out of order (`s < next_exp`), the statistic is not affected.
	///
	/// Note that only original (not retransmitted) SRT DATA packets are taken into account. Refer to
	/// [rx_retransmit_data](#rx_retransmit_data) for the formula for obtaining the total number of
	/// lost retransmitted packets.
	pub rx_loss_data: u64, // pktRcvLossTotal

	/// The total number of retransmitted packets sent by the SRT sender.
	///
	/// This statistic is not interchangeable with the receiver [rx_retransmit_data](#rx_retransmit_data)
	/// statistic.
	pub tx_retransmit_data: u64, // pktRetransTotal

	/// The total number of retransmitted packets registered at the receiver side.
	///
	/// This statistic is not interchangeable with the sender [tx_retransmit_data](#tx_retransmit_data)
	/// statistic.
	///
	/// Note that the total number of lost retransmitted packets can be calculated as the total
	/// number of retransmitted packets sent by receiver minus the total number of retransmitted
	/// packets registered at the receiver side:  `tx_retransmit_data - rx_retransmit_data`.
	pub rx_retransmit_data: u64, // pktRcvRetransTotal

	/// The total number of sent ACK (Acknowledgement) control packets.
	pub tx_ack: u64, // pktSentACKTotal

	/// The total number of received ACK (Acknowledgement) control packets.
	pub rx_ack: u64, // pktRecvACKTotal

	pub tx_light_ack: u64,

	pub rx_light_ack: u64,

	/// The total number of sent NAK (Negative Acknowledgement) control packets.
	pub tx_nak: u64, // pktSentNAKTotal

	/// The total number of received NAK (Negative Acknowledgement) control packets.
	pub rx_nak: u64, // pktRecvNAKTotal

	/// The total number of sent ACK2 (Acknowledgement Acknowledgement) control packets.
	pub tx_ack2: u64,

	/// The total number of received ACK2 (Acknowledgement Acknowledgement) control packets.
	pub rx_ack2: u64,

	/// The total number of DATA packets _dropped_ by the SRT sender that have no chance to be
	/// delivered in time (refer to [TLPKTDROP](https://github.com/Haivision/srt-rfc/blob/master/draft-sharabayko-mops-srt.md#too-late-packet-drop-too-late-packet-drop)
	/// mechanism).
	///
	/// Packets may be dropped conditionally when both `SRTO_TSBPDMODE` and `SRTO_TLPKTDROP` socket
	/// options are enabled, refer to [SRT API Socket Options](API-socket-options.md).
	///
	/// The delay before TLPKTDROP mechanism is triggered is calculated as follows
	/// `SRTO_PEERLATENCY + SRTO_SNDDROPDELAY + 2 * interval between sending ACKs`,
	/// where `SRTO_PEERLATENCY` is the configured SRT latency, `SRTO_SNDDROPDELAY` adds an extra to
	/// `SRTO_PEERLATENCY` delay, the default `interval between sending ACKs` is 10 milliseconds. The
	/// minimum delay is `1000 + 2 * interval between sending ACKs` milliseconds.
	pub tx_dropped_data: u64, // pktSndDropTotal

	/// Sequences made permanently undeliverable by a drop request or playout skip.
	pub rx_dropped_data: u64, // pktRcvDropTotal

	/// The total number of packets that failed to be decrypted at the receiver side.
	pub rx_decrypt_errors: u64, // pktRcvUndecryptTotal

	/// Same as [tx_data](#tx_data), but expressed in bytes, including payload and all the headers
	/// (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT).
	pub tx_bytes: u64, // byteSentTotal

	/// Same as [rx_data](#rx_data), but expressed in bytes, including payload and all the headers
	/// (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT).
	pub rx_bytes: u64, // byteRecvTotal

	/// Same as [tx_retransmit_data](#tx_retransmit_data), but expressed in bytes, with the headers
	/// [tx_bytes](#tx_bytes) counts.
	pub tx_retransmit_bytes: u64, // byteRetransTotal

	/// Same as [rx_unique_data](#tx_unique_data), but expressed in bytes, including payload and all
	/// the headers (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT).
	pub rx_unique_bytes: u64, // byteRecvUniqueTotal

	/// Same as [rx_loss_data](#rx_loss_data), but expressed in bytes, including payload and all the
	/// headers (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT). Bytes for the presently missing (either
	/// reordered or lost) packets' payloads are estimated based on the average packet size.
	pub rx_loss_bytes: u64, // byteRcvLossTotal

	/// Same as [tx_dropped_data](#tx_dropped_data), but expressed in bytes, including payload and
	/// all the headers (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT).
	pub tx_dropped_bytes: u64, // byteSndDropTotal

	/// Estimated wire bytes made permanently undeliverable, using the mean received packet size.
	pub rx_dropped_bytes: u64,
	/// Wire bytes received outside the forward receive window.
	pub rx_rejected_bytes: u64,
	/// Packet arrivals rejected outside the forward receive window.
	pub rx_rejected_data: u64,

	/// Same as [rx_decrypt_errors](#rx_decrypt_errors), but expressed in bytes, including payload
	/// and all the headers (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT).
	pub rx_decrypt_error_bytes: u64, // byteRcvUndecryptTotal

	/// Packets in the sender's buffer, sent or not, that are not yet acknowledged or dropped.
	pub tx_buffered_data: u64, // pktSndBuf

	/// `tx_buffered_data` in wire bytes.
	pub tx_buffered_bytes: u64, // byteSndBuf

	/// The timespan of packets in the sender's buffer.
	pub tx_buffered_time: Duration, // msSndBuf

	/// The timespan of acknowledged packets in the receiver's buffer.
	///
	/// A packet can be acknowledged, but not yet ready to play. This range includes all packets
	/// regardless of whether they are ready to play or not.
	pub rx_acknowledged_time: Duration, // msRcvBuf

	/// The peer receiver's smoothed round-trip time, as its latest accepted ACK carries it.
	///
	/// `None` until an ACK carries one, or while the peer's estimate is negative.
	pub tx_average_rtt: Option<Duration>, // msRTT

	/// The receiver's smoothed round-trip time, measured from each ACK to its ACK2.
	///
	/// `None` until the first ACK2 arrives.
	pub rx_average_rtt: Option<Duration>, // msRTT

	/// The number of packets received but IGNORED due to having arrived too late.
	///
	/// Makes sense only if TSBPD and TLPKTDROP are enabled.
	///
	/// An offset between sequence numbers of the newly arrived DATA packet and latest acknowledged
	/// DATA packet is calculated. If the offset is negative, the packet is considered late, meaning
	/// that it was either already acknowledged or dropped by TSBPD as too late to be delivered.
	///
	/// Retransmitted packets can also be considered late.
	pub rx_belated_data: u64, // pktRcvBelated
}

impl SocketStatistics {
	pub(crate) fn record_receiver_drops(&mut self, total: u64) {
		let mean_size = self.rx_bytes.checked_div(self.rx_data).unwrap_or_default();
		self.rx_dropped_bytes += (total - self.rx_dropped_data) * mean_size;
		self.rx_dropped_data = total;
	}

	pub fn new() -> Self {
		Self::default()
	}
}
