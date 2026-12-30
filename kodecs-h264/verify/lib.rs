#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "api.rs"]
pub mod api;

#[path = "../src/syntax/mod.rs"]
pub mod syntax;

#[cfg(not(verus_keep_ghost))]
#[path = "../src/decode/mod.rs"]
pub mod decode;
