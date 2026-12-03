//! SPA support interfaces.

/// System event types.
pub mod system {
	bitflags::bitflags! {
		/// IO events a loop source waits for or reports.
		#[derive(Debug, PartialEq, Eq, Clone, Copy)]
		pub struct IoFlags: u32 {
			/// There is data to read.
			const IN = crate::spa::sys::SPA_IO_IN;
			/// Writing is possible.
			const OUT = crate::spa::sys::SPA_IO_OUT;
			/// An error has occurred.
			const ERR = crate::spa::sys::SPA_IO_ERR;
			/// The IO channel has hung up.
			const HUP = crate::spa::sys::SPA_IO_HUP;
		}
	}
}
