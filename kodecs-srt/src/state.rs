//! What the shell derives from the core's opaque state: copies of it, which it compares and hashes by
//! all that decides what comes next.

use std::{
	fmt,
	hash::{Hash, Hasher},
};

use crate::api::{Feedback, Store, Window};

macro_rules! state {
	($($name:ident)*) => {$(
		impl Clone for $name {
			fn clone(&self) -> Self {
				self.copy()
			}
		}

		impl PartialEq for $name {
			fn eq(&self, other: &Self) -> bool {
				self.state() == other.state()
			}
		}

		impl Eq for $name {}

		impl Hash for $name {
			fn hash<H: Hasher>(&self, state: &mut H) {
				self.state().hash(state);
			}
		}

		impl fmt::Debug for $name {
			fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
				f.debug_tuple(stringify!($name)).field(&self.state()).finish()
			}
		}
	)*};
}

state!(Feedback Store Window);
