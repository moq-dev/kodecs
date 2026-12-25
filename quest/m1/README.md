# Next

## Goal

Fix the bugs users can see (including SRT's live burst-pacing, vanished-peer,
and NAK-amplification sender bugs), make the Nightly and CI gates fast and
trustworthy, and give PipeWire an API that makes misuse impossible to write
before MoQ first depends on it. Pure-Rust big features and rewrites wait in
`m2` behind each crate's native Rattle port. Not planned here: new codecs,
frame threading, or expanding Verus to new modules beyond its `AGENTS.md`
surface (closing gaps inside existing verified modules such as `decode/mc.rs`
remains in scope until native Rattle replaces them).
