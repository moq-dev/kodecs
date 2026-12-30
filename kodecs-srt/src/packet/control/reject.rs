//! Why a handshake was refused, by the codes that libsrt gives.

use std::fmt::{self, Display, Formatter};

macro_rules! reasons {
	($(#[$about:meta])* $name:ident as $kind:ident { $($(#[$doc:meta])* $reason:ident = $code:literal: $text:literal,)* }) => {
		$(#[$about])*
		#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
		#[non_exhaustive]
		pub enum $name {
			$($(#[$doc])* $reason = $code,)*
		}

		impl TryFrom<i32> for $name {
			type Error = i32;
			fn try_from(value: i32) -> Result<Self, Self::Error> {
				match value {
					$($code => Ok(Self::$reason),)*
					other => Err(other),
				}
			}
		}

		impl From<$name> for i32 {
			fn from(reason: $name) -> i32 {
				reason as i32
			}
		}

		impl From<$name> for RejectReason {
			fn from(reason: $name) -> Self {
				Self::$kind(reason)
			}
		}

		impl Display for $name {
			fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
				f.write_str(match self {
					$(Self::$reason => $text,)*
				})
			}
		}
	};
}

reasons! {
	/// Transport-level handshake refusal codes in the 1000–1999 range.
	CoreRejectReason as Core {
		/// A system operation failed.
		System = 1001: "broken due to system function error",
		/// The peer refused the connection.
		Peer = 1002: "connection was rejected by peer",
		/// Resource allocation failed.
		Resource = 1003: "internal problem with resource allocation",
		/// The handshake contained invalid data.
		Rogue = 1004: "incorrect data in handshake messages",
		/// The listener's pending connection queue is full.
		Backlog = 1005: "listener's backlog exceeded",
		/// An internal protocol implementation error occurred.
		Ipe = 1006: "internal program error",
		/// The socket is closing.
		Close = 1007: "socket is closing",
		/// The peer does not meet the minimum protocol version.
		Version = 1008: "peer is older version than agent's minimum set",
		/// Rendezvous cookies collided.
		RdvCookie = 1009: "rendezvous cookie collision",
		/// The passphrase did not unlock the media keys.
		BadSecret = 1010: "wrong password",
		/// Encryption was required or unexpected, or the key was shorter than the listener's minimum.
		Unsecure = 1011: "password required or unexpected, or key too short",
		/// The endpoints disagree on message versus stream delivery.
		MessageApi = 1012: "streamapi/messageapi collision",
		/// The congestion control modes are incompatible.
		Congestion = 1013: "incompatible congestion-controller type",
		/// The packet filters are incompatible.
		Filter = 1014: "incompatible packet filter",
		/// The connection group settings are incompatible.
		Group = 1015: "incompatible group",
		/// The handshake timed out.
		Timeout = 1016: "connection timeout",
	}
}

reasons! {
	/// Application refusal codes in the 2000–2999 range.
	ServerRejectReason as Server {
		/// The service gave no specific reason.
		Fallback = 2000: "the application wants to report some problem, but can't precisely specify it",
		/// The service does not recognize a stream ID key.
		KeyNotSup = 2001: "The key used in the StreamID keyed string is not supported by the service",
		/// The requested file path is invalid or missing.
		Filepath = 2002: "The resource type designates a file and the path is either wrong syntax or not found",
		/// The requested virtual host is unknown.
		HostNotFound = 2003: "The `h` host specification was not recognized by the service",
		/// The request has invalid syntax.
		BadRequest = 2400: "General syntax error in the SocketID specification (also a fallback code for undefined cases)",
		/// Authentication failed.
		Unauthorized = 2401: "Authentication failed, provided that the user was correctly identified and access to the required resource would be granted",
		/// The service is overloaded or the caller exhausted its quota.
		Overload = 2402: "The server is too heavily loaded, or you have exceeded credits for accessing the service and the resource",
		/// The caller lacks access to the resource.
		Forbidden = 2403: "Access denied to the resource by any kind of reason",
		/// The requested resource was not found.
		Notfound = 2404: "Resource not found at this time",
		/// The requested access mode is unavailable for this resource.
		BadMode = 2405: "The mode specified in `m` key in StreamID is not supported for this request",
		/// The service cannot satisfy the requested parameters or format.
		Unacceptable = 2406: "The requested parameters specified in SocketID cannot be satisfied for the requested resource. Also when m=publish and the data format is not acceptable",
		/// The resource cannot currently be modified.
		Conflict = 2409: "The resource being accessed is already locked for modification. This is in case of m=publish and the specified resource is currently read-only",
		/// The service does not support the requested media type.
		NotSupMedia = 2415: "The media type is not supported by the application. This is the `t` key that specifies the media type as stream, file and auth, possibly extended by the application",
		/// The resource is locked against all access.
		Locked = 2423: "The resource being accessed is locked for any access",
		/// A required session disconnected.
		FailedDepend = 2424: "The request failed because it specified a dependent session ID that has been disconnected",
		/// An unexpected server error occurred.
		InternalServerError = 2500: "Unexpected internal server error",
		/// The server recognizes the operation but does not implement it.
		Unimplemented = 2501: "The request was recognized, but the current version doesn't support it (unimplemented)",
		/// The gateway's upstream endpoint rejected the connection.
		Gateway = 2502: "The server acts as a gateway and the target endpoint rejected the connection",
		/// The service is temporarily unavailable.
		Down = 2503: "The service has been temporarily taken over by a stub reporting this error. The real service can be down for maintenance or crashed",
		/// The service does not support the requested SRT version.
		Version = 2505: "SRT version not supported. This might be either unsupported backward compatibility, or an upper value of a version",
		/// The service lacks storage for the requested archive.
		NoRoom = 2507: "The data stream cannot be archived due to lacking storage space. This is in case when the request type was to send a file or the live stream to be archived",
	}
}

/// Handshake refusal code. Conversion rejects values below 1,000.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectReason {
	/// Recognized transport refusal.
	Core(CoreRejectReason),
	/// Unknown transport refusal, preserving the numeric code.
	CoreUnrecognized(i32),

	/// Recognized application refusal.
	Server(ServerRejectReason),
	/// Unknown application refusal, preserving the numeric code.
	ServerUnrecognized(i32),

	/// User-defined code of 3,000 or higher.
	User(i32),
}

/// Returns error if value < 1000
impl TryFrom<i32> for RejectReason {
	type Error = i32;
	fn try_from(value: i32) -> Result<Self, Self::Error> {
		match value {
			v if v < 1000 => Err(v),
			v if v < 2000 => Ok(match CoreRejectReason::try_from(v) {
				Ok(rr) => RejectReason::Core(rr),
				Err(rr) => RejectReason::CoreUnrecognized(rr),
			}),
			v if v < 3000 => Ok(match ServerRejectReason::try_from(v) {
				Ok(rr) => RejectReason::Server(rr),
				Err(rr) => RejectReason::ServerUnrecognized(rr),
			}),
			v => Ok(RejectReason::User(v)),
		}
	}
}

impl From<RejectReason> for i32 {
	fn from(rr: RejectReason) -> i32 {
		match rr {
			RejectReason::Core(c) => c.into(),
			RejectReason::CoreUnrecognized(c) => c,
			RejectReason::Server(s) => s.into(),
			RejectReason::ServerUnrecognized(s) => s,
			RejectReason::User(u) => u,
		}
	}
}

impl Display for RejectReason {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		match self {
			RejectReason::Core(c) => write!(f, "{c}"),
			RejectReason::CoreUnrecognized(c) => write!(f, "Unrecognized core error: {c}"),
			RejectReason::Server(s) => write!(f, "{s}"),
			RejectReason::ServerUnrecognized(s) => write!(f, "Unrecognized server error: {s}"),
			RejectReason::User(u) => write!(f, "User error: {u}"),
		}
	}
}
