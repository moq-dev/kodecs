use super::*;

/// The daemon's states, including one newer than this crate, which has no name for it.
#[test]
fn states() {
	// SAFETY: `pw_link_info` is plain C data; all-zero is a valid empty value.
	let mut raw: crate::sys::pw_link_info = unsafe { mem::zeroed() };
	raw.error = c"no more ports".as_ptr();
	let mut check = |state, expected| {
		raw.state = state;
		// SAFETY: `LinkInfoRef` is `repr(transparent)` over `pw_link_info`.
		let info = unsafe { &*ptr::from_ref(&raw).cast::<LinkInfoRef>() };
		assert_eq!(info.state(), expected);
		assert!(info.format().is_none() && info.props().is_none());
		assert!(format!("{info:?}").contains(&format!("{expected:?}")));
	};
	check(-2, LinkState::Error("no more ports".into()));
	check(-1, LinkState::Unlinked);
	check(0, LinkState::Init);
	check(4, LinkState::Active);
	check(42, LinkState::Unknown(42));
}
