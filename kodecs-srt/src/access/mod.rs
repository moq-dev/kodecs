use std::{
	convert::TryFrom,
	error::Error,
	fmt::{self, Display},
	str::FromStr,
};

/// What `Debug` shows for a value that can carry credentials.
const REDACTED: fmt::Arguments<'static> = format_args!("[redacted]");

pub use crate::packet::control::{CoreRejectReason, RejectReason, ServerRejectReason};

// See https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#appendix-B
/// Ordered stream ID entries. Parsing requires a `#!::` prefix and comma-separated `key=value` pairs.
///
/// Values can carry credentials, so `Debug` hides them. `Display` shows the whole list.
#[derive(Debug, PartialEq, Eq)]
pub struct AccessControlList(pub Vec<AccessControlEntry>);

/// One stream ID entry, split at the first equals sign. `Debug` hides its value.
#[derive(PartialEq, Eq)]
pub struct AccessControlEntry {
	/// Field name, including any application-defined key.
	pub key: String,
	/// Text after the first equals sign, possibly empty.
	pub value: String,
}

/// Purpose advertised by the stream ID's `t` field.
#[non_exhaustive]
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum ConnectionType {
	/// Live media stream.
	Stream,
	/// File transfer request. Parsing the ID does not enable file mode.
	File,
	/// Authentication request.
	Auth,
}

/// Direction requested by the caller in the `m` field.
#[non_exhaustive]
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum ConnectionMode {
	/// Receive a resource from the listener.
	Request,
	/// Send a resource to the listener.
	Publish,
	/// Send and receive on the same connection.
	Bidirectional,
}

/// A recognized stream ID entry. Conversion fails for unknown keys or type and mode values.
/// `Debug` shows only which entry it is, and a type or mode.
#[derive(Clone)]
#[non_exhaustive]
pub enum StandardAccessControlEntry {
	/// Caller identity (`u`).
	UserName(String),
	/// Requested resource (`r`).
	ResourceName(String),
	/// Virtual host (`h`).
	HostName(String),
	/// Application session identifier (`s`).
	SessionId(String),
	/// Connection purpose (`t`).
	Type(ConnectionType),
	/// Requested direction (`m`).
	Mode(ConnectionMode),
}

/// Syntax error parsing a stream ID list or one of its entries.
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ParseAccessControlEntryError {
	/// An entry lacks an equals sign.
	NoValue,
	/// The stream ID lacks the `#!::` prefix.
	WrongStart,
}

impl fmt::Debug for AccessControlEntry {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("AccessControlEntry")
			.field("key", &self.key)
			.field("value", &REDACTED)
			.finish()
	}
}

impl fmt::Debug for StandardAccessControlEntry {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let (name, value): (_, &dyn fmt::Debug) = match self {
			Self::UserName(_) => ("UserName", &REDACTED),
			Self::ResourceName(_) => ("ResourceName", &REDACTED),
			Self::HostName(_) => ("HostName", &REDACTED),
			Self::SessionId(_) => ("SessionId", &REDACTED),
			Self::Type(ty) => ("Type", ty),
			Self::Mode(mode) => ("Mode", mode),
		};
		f.debug_tuple(name).field(value).finish()
	}
}

impl Display for AccessControlList {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let mut iter = self.0.iter().fuse();
		if let Some(item) = iter.next() {
			write!(f, "#!::{item}")?;
		}

		for item in iter {
			write!(f, ",{item}")?;
		}
		Ok(())
	}
}

impl FromStr for AccessControlList {
	type Err = ParseAccessControlEntryError;
	fn from_str(mut s: &str) -> Result<Self, Self::Err> {
		if !s.starts_with("#!::") {
			return Err(ParseAccessControlEntryError::WrongStart);
		}
		s = &s[4..]; // skip start

		Ok(AccessControlList(
			s.split(',').map(str::parse).collect::<Result<Vec<_>, _>>()?,
		))
	}
}

impl AccessControlEntry {
	fn new(key: impl Into<String>, value: impl Into<String>) -> AccessControlEntry {
		AccessControlEntry {
			key: key.into(),
			value: value.into(),
		}
	}
}

impl Display for AccessControlEntry {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}={}", self.key, self.value)
	}
}

impl FromStr for AccessControlEntry {
	type Err = ParseAccessControlEntryError;
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let eq = s.find('=').ok_or(ParseAccessControlEntryError::NoValue)?;
		let (k, v) = s.split_at(eq);

		Ok(AccessControlEntry::new(k, &v[1..])) // skip =, which is a one bye char
	}
}

macro_rules! string_enum {
	($ty:ident { $($variant:ident => $text:literal),* $(,)? }) => {
		impl Display for $ty {
			fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
				match self {
					$(Self::$variant => f.write_str($text),)*
				}
			}
		}

		impl FromStr for $ty {
			type Err = ();

			fn from_str(s: &str) -> Result<Self, Self::Err> {
				match s {
					$($text => Ok(Self::$variant),)*
					_ => Err(()),
				}
			}
		}
	};
}

string_enum!(ConnectionType {
	Stream => "stream",
	File => "file",
	Auth => "auth",
});

string_enum!(ConnectionMode {
	Request => "request",
	Publish => "publish",
	Bidirectional => "bidirectional",
});

impl TryFrom<AccessControlEntry> for StandardAccessControlEntry {
	type Error = ();

	fn try_from(value: AccessControlEntry) -> Result<Self, Self::Error> {
		match &value.key[..] {
			"u" => Ok(StandardAccessControlEntry::UserName(value.value)),
			"r" => Ok(StandardAccessControlEntry::ResourceName(value.value)),
			"h" => Ok(StandardAccessControlEntry::HostName(value.value)),
			"s" => Ok(StandardAccessControlEntry::SessionId(value.value)),
			"t" => Ok(StandardAccessControlEntry::Type(value.value.parse()?)),
			"m" => Ok(StandardAccessControlEntry::Mode(value.value.parse()?)),
			_ => Err(()),
		}
	}
}

impl From<StandardAccessControlEntry> for AccessControlEntry {
	fn from(sace: StandardAccessControlEntry) -> Self {
		match sace {
			StandardAccessControlEntry::UserName(un) => AccessControlEntry::new("u", un),
			StandardAccessControlEntry::ResourceName(rn) => AccessControlEntry::new("r", rn),
			StandardAccessControlEntry::HostName(hn) => AccessControlEntry::new("h", hn),
			StandardAccessControlEntry::SessionId(sid) => AccessControlEntry::new("s", sid),
			StandardAccessControlEntry::Type(ty) => AccessControlEntry::new("t", format!("{ty}")),
			StandardAccessControlEntry::Mode(m) => AccessControlEntry::new("m", format!("{m}")),
		}
	}
}

impl Display for StandardAccessControlEntry {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		AccessControlEntry::from(self.clone()).fmt(f)
	}
}

impl Display for ParseAccessControlEntryError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			ParseAccessControlEntryError::NoValue => write!(f, "No value to corresponding key"),
			ParseAccessControlEntryError::WrongStart => {
				write!(f, "Access control entry did not start with #!::")
			}
		}
	}
}

impl Error for ParseAccessControlEntryError {}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parse_ace() {
		let ace_str = "#!::u=admin,r=bluesbrothers1_hi";
		let ace = ace_str.parse::<AccessControlList>().unwrap();

		assert_eq!(
			ace,
			AccessControlList(vec![
				AccessControlEntry::new("u", "admin"),
				AccessControlEntry::new("r", "bluesbrothers1_hi")
			])
		);

		assert_eq!(ace_str, format!("{ace}"))
	}

	#[test]
	fn debug_hides_values() {
		let list = "#!::u=hunter2,t=stream,m=publish".parse::<AccessControlList>().unwrap();
		assert_eq!(
			format!("{:?}", list.0[0]),
			r#"AccessControlEntry { key: "u", value: [redacted] }"#
		);
		assert!(!format!("{list:?}").contains("hunter2"));
		let standard: Vec<_> = list
			.0
			.into_iter()
			.map(|e| StandardAccessControlEntry::try_from(e).unwrap())
			.collect();
		assert_eq!(
			format!("{standard:?}"),
			"[UserName([redacted]), Type(Stream), Mode(Publish)]"
		);
	}
}
