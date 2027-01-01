# Retire remaining pure-crate Rust shells, third-party crypto, and wasm-bindgen demos

## Goal

Eliminate all remaining hand-written Rust across `kodecs`'s 13 pure crates
(`aac`, `aec`, `flv`, `h264`, `h265`, `mp4`, `mpegts`, `opus`, `rtmp`, `rtsp`,
`srt`, `webrtc`, `yuv`), third-party RustCrypto/`dimpl` DTLS dependencies, and
the `wasm-bindgen` browser crates (`site/wasm`, `demo/wasm`), while continuing
to publish offline crates.io Rust crates directly via `snek`/`mir2rs` and
compiling web bundles directly via `snek js` (`mir2llvm -> wasm32`).

Non-goals: rewriting hardware/OS driver FFI layers (owned by
[hw-rattle-drivers](/quest/m3/hw-rattle-drivers/README.md)) or test/harness/
fuzz crates (owned by
[rattle-harnesses-and-fuzz](/quest/m3/rattle-harnesses-and-fuzz/README.md));
leaving `kixel-ai/rind` (the sole repo explicitly staying in Rust for
Lean-proved assembly crypto).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite):

- ✅ Split pure-crate Rust retirement into four focused `[S]`/`[M]` quests
  gated on their exact upstream `snek` prerequisites:
  1. [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md)
     (gated on [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934),
     [kixel-ai/snek#821](https://github.com/kixel-ai/snek/issues/821), and
     [kixel-ai/snek#880](https://github.com/kixel-ai/snek/issues/880))
  2. [crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md)
     (gated on [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932)
     and [kixel-ai/snek#596](https://github.com/kixel-ai/snek/issues/596))
  3. [site-wasm-to-snek-js](/quest/m3/retire-rust-shells/site-wasm-to-snek-js.md)
  4. [demo-wasm-to-snek-js](/quest/m3/retire-rust-shells/demo-wasm-to-snek-js.md)
     (both web quests gated on `m2` `.rt` cores and unblocked `snek js`
     `+simd128` after LLVM 23's `lshr` fix,
     [kixel-ai/snek#887](https://github.com/kixel-ai/snek/issues/887)).
