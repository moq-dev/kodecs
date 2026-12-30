//! Bounded `klaw::history` checks of the two stateful halves of the client, each replayed from
//! scratch beside a reference written from the documented contract.
#![forbid(unsafe_code)]

#[path = "model/depacketizer.rs"]
mod depacketizer;
#[path = "model/session.rs"]
mod session;
