//! CABAC arithmetic decoding and non-neighbour binarizations.
#![forbid(unsafe_code)]

pub use crate::api::{CabacEngine as Engine, Cat, State};

#[cfg(test)]
mod test;
