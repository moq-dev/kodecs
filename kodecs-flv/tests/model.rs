//! Bounded `klaw::history` checks of the readers and writers. Each history builds one message a
//! record or token at a time, beside a reference written from the specifications.
#![forbid(unsafe_code)]

#[path = "model/media.rs"]
mod media;
#[path = "model/script.rs"]
mod script;
