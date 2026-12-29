use super::*;
use libc::c_ushort;

#[test]
fn revents_retain_unknown_bits() {
	// 0x4000 is no `POLL*` constant `Flags` names, and 0x8000 sets the sign bit.
	for unknown in [0x4000, 0x8000] {
		let flags = revents_flags(unknown | libc::POLLIN as c_ushort);
		assert!(flags.contains(Flags::IN));
		assert_eq!(flags.bits() as c_ushort, unknown | libc::POLLIN as c_ushort);
	}
}

#[test]
fn finite_timeouts_never_become_infinite_or_round_down() {
	assert_eq!(timeout_ms(None).unwrap(), -1);
	assert_eq!(timeout_ms(Some(Duration::ZERO)).unwrap(), 0);
	assert_eq!(timeout_ms(Some(Duration::from_nanos(1))).unwrap(), 1);
	assert_eq!(timeout_ms(Some(Duration::from_micros(1_001))).unwrap(), 2);
	let max = Duration::from_millis(i32::MAX as u64);
	assert_eq!(timeout_ms(Some(max)).unwrap(), i32::MAX);
	for timeout in [max + Duration::from_nanos(1), Duration::MAX] {
		assert!(matches!(timeout_ms(Some(timeout)), Err(Error::Alsa(_, libc::EINVAL))));
	}
}

#[test]
fn an_elapsed_timeout_is_no_error() {
	assert_eq!(poll(&mut [], Some(Duration::ZERO)).unwrap(), 0);
}
