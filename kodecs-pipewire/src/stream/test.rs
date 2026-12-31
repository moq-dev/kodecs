//! A stream over a dangling pointer, so a mutator that reached libpipewire would fail to load it
//! (and under Miri, which cannot).

use super::*;

#[test]
fn destroying_stream_refuses_mutators() {
	let (pool, _returned) = Pool::new().unwrap();
	let stream = Stream::<Input> {
		direction: PhantomData,
		ptr: ptr::NonNull::dangling(),
		node: Cell::new(Some(Node::Destroying)),
		calling: Cell::new(0),
		pool,
	};
	let errno = crate::tests::errno;
	let busy = Some(libc::EBUSY);
	assert_eq!(errno(stream.update_params(&[])), busy);
	assert_eq!(errno(stream.set_active(true)), busy);
	assert_eq!(errno(stream.set_active(false)), busy);
	assert_eq!(errno(stream.set_error(-libc::EIO, "destroying")), busy);
	assert_eq!(errno(stream.connect(Connect::default())), busy);
	assert_eq!(errno(stream.disconnect()), busy);
	// These need the node, whatever became of it.
	let not_connected = Some(libc::ENOTCONN);
	assert_eq!(errno(stream.flush(false)), not_connected);
	assert_eq!(errno(stream.set_control(0, &[])), not_connected);
	assert_eq!(errno(stream.trigger_process()), not_connected);
	assert!(!stream.is_driving());
}
