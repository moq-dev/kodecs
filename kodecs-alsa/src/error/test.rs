use super::*;

// The original checked Rust calculation is independent of the core's range check.
fn errno(code: impl Into<i64>) -> c_int {
	code.into()
		.checked_neg()
		.and_then(|n| c_int::try_from(n).ok())
		.unwrap_or(libc::ERANGE)
}

#[test]
fn from_code_min() {
	assert!(matches!(
		from_code("snd_pcm_test", i32::MIN),
		Err(Error::Alsa("snd_pcm_test", libc::ERANGE))
	));
	assert_eq!(from_code("snd_pcm_test", 3).unwrap(), 3);
	assert!(matches!(
		from_code("snd_pcm_test", -libc::EPIPE),
		Err(Error::Alsa("snd_pcm_test", libc::EPIPE))
	));
}

#[test]
fn alsa_return_codes() {
	for code in [
		i64::MIN,
		-i64::from(u32::MAX),
		i64::from(i32::MIN) - 1,
		i64::from(i32::MIN),
		-i64::from(i32::MAX),
		-i64::from(libc::ESTRPIPE),
		-i64::from(libc::EPIPE),
		-i64::from(libc::EINTR),
		-1,
		0,
		1,
		i64::from(i32::MAX),
		i64::MAX,
	] {
		match from_code("test", code) {
			Ok(value) => assert!(code >= 0 && value == code),
			Err(Error::Alsa("test", n)) => assert!(code < 0 && n == errno(code)),
			Err(err) => panic!("{err}"),
		}
		if let Ok(err) = i32::try_from(code) {
			assert_eq!(crate::api::recovery(err), (err > 0).then(|| -err));
		}
	}
}
