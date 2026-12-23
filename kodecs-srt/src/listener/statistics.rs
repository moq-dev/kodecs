/// Cumulative event counts since this listener started.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct ListenerStatistics {
	/// Successfully parsed datagrams, including unsolicited ones.
	pub rx_packets: u64,
	/// Malformed datagrams.
	pub rx_parse_errors: u64,
	/// Packets that reached no session and were not a handshake that could start one.
	pub rx_unsolicited: u64,

	/// Answers to a caller's first handshake packet.
	pub tx_packets: u64,

	/// Packets handed out for the connections they belong to.
	pub delegated_packets: u64,

	/// Callers handed out to be answered.
	pub cx_inbound: u64,
	/// Callers accepted.
	pub cx_opened: u64,
	/// Connections removed.
	pub cx_dropped: u64,
	/// Refusals, including repeated ones.
	pub cx_rejected: u64,
}
