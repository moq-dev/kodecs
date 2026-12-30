#![doc = include_str!("../README.md")]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod image;
#[forbid(unsafe_code)]
mod resize;
pub use image::*;
pub use resize::*;

#[cfg(test)]
mod test;
