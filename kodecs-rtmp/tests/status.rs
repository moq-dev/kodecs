//! Exercise the conversion from a downstream crate. The public status type
//! is non-exhaustive, so consumers receive it from the RTMP client.
use kodecs_rtmp::{Error, client::Status};

#[test]
fn a_client_status_converts_to_the_shared_error() {
	let _: fn(Status) -> Error = Error::from;
}
