//! `klaw` replays every bounded history of what a transport stream may do to the state machines, and
//! holds each to a model of the sender or the receiver that shares none of their arithmetic.

mod buffers;
mod clock;
mod continuity;
mod differential;
mod reference;
mod schedule;
mod tables;
