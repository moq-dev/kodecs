//! Auto-generated bindings to NVIDIA Video Codec SDK.
//!
//! The bindings were generated from the vendored headers with
//! [bindgen](https://github.com/rust-lang/rust-bindgen);
//! `linux_sys/bindgen.sh` regenerates them.
//!
//! Every enum, such as [`NVENCSTATUS`](nvEncodeAPI::NVENCSTATUS) or
//! [`cudaVideoCodec`](cuviddec::cudaVideoCodec), is an integer newtype, so a
//! value newer than these headers is still valid.

#[expect(dead_code, reason = "private bindings include unused SDK constants")]
mod guid;
#[expect(dead_code, reason = "private bindings include unused SDK constants")]
mod version;

// The bindgen output is plain C-ABI type/enum/fn-pointer definitions generated
// for Linux, the only target that loads the driver. They compile on every
// target, so the crate builds elsewhere as a stub that never loads NVENC.
// Their layout tests are gated to Linux (`linux_sys/bindgen.sh` re-applies it): on
// Windows `c_ulong` is 32-bit, so the Linux offsets don't hold there.
#[expect(clippy::allow_attributes, reason = "bindgen output")]
#[allow(warnings, reason = "bindgen output")]
#[rustfmt::skip]
mod linux_sys;
pub use linux_sys::*;

#[cfg(test)]
mod test;
