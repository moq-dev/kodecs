# [S] Remove replaceable dependencies and trim rand, sha1, and proptest in kodecs-srt and kodecs-rtmp

## Goal

Delete `derive_more`, `array-init`, `arraydeque`, and 4 trivial dev-dependencies (`assert_matches`, `pretty_assertions`, `hex`, `rand_distr`) from `kodecs-srt`; delete `byteorder` and normal `rand` from `kodecs-rtmp`; and trim `rand`, `sha1`, and `proptest` default features across both crates with no public API, wire, or MSRV 1.91 regressions.

Non-goals: replacing SRT's RustCrypto primitives (`aes`, `aes-kw`, `cipher`, `ctr`, `hmac`, `pbkdf2`, `sha1`, `zeroize`) or `chacha20`, or removing `rind` / Flash Player 9 handshake code (owned by `/quest/m2/kodecs-rtmp-drop-fp9-handshake.md`).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` dependency audit):

- ✅ Delete `rand` from `kodecs-rtmp`'s library dependencies (using a ~15-line deterministic PRNG expanding the caller's `[u8; 32]` seed into P1 padding, keeping `rand` in dev-dependencies for doctests/interop) and trim `kodecs-srt`'s `rand` to `default-features = false` (moving default `rand` to dev-dependencies and returning `chacha20::ChaCha12Rng` in `kodecs-srt/src/fuzz.rs:678`) (rejected: keeping `rand` with `std_rng` in `kodecs-rtmp`'s normal dependencies).

Implementation:

1. **`kodecs-srt` normal dependency cuts and feature trims**:
   - **Delete `derive_more`** (`kodecs-srt/Cargo.toml:33`): implement `Deref`/`Display`/`Into`/`Add`/`Sub`/`Mul` directly (or via a small local `macro_rules!`) on the 5 `pub(crate)` `u64` newtypes in `kodecs-srt/src/options/units.rs` (removes `derive_more`, `derive_more-impl`, `convert_case`, `unicode-segmentation`, `unicode-xid`, and the sole `syn v2` pull for published `kodecs-srt` consumers).
   - **Delete `array-init` and `arraydeque`** (`kodecs-srt/Cargo.toml:25-26`, both dormant and `arraydeque` uses `unsafe`): replace the two 16-element wrapping windows in `kodecs-srt/src/protocol/receiver/arq.rs` with a ~20-line safe `Ring16<T>` backed by `[T; 16]`, and replace the temporary `ArrayDeque` collect in `ArrivalSpeed::calculate()` with a single `.fold(...)`.
   - **Trim `sha1`** (`kodecs-srt/Cargo.toml:38`): set `sha1 = { version = "0.11.0", default-features = false }` to drop `const-oid` and `digest/{oid,alloc}`.
   - **Trim `rand`** (`kodecs-srt/Cargo.toml:37`): set `rand = { version = "0.10.1", default-features = false }` in `[dependencies]`, add `rand = "0.10.1"` to `[dev-dependencies]`, and update `kodecs-srt/src/fuzz.rs:678` (`seeded()`) to return `chacha20::ChaCha12Rng` (already a direct dependency). Preserves `rand::CryptoRng` in public signatures while dropping `getrandom` and wasm32 `wasm-bindgen` from library consumers.
   - Align `bitflags = "2"` (`kodecs-srt/Cargo.toml:27`).
2. **`kodecs-srt` dev-dependency cuts and trims**:
   - **Trim `proptest`** (`kodecs-srt/Cargo.toml:51`): set `proptest = { version = "1.12.0", default-features = false, features = ["std"] }` (matching `moq-dev/moq`).
   - **Delete `assert_matches`** (`kodecs-srt/Cargo.toml:45`, unmaintained since 2021; zero `=>` arms used): replace with a ~6-line local `#[cfg(test)] macro_rules! assert_matches` (stays compatible with MSRV 1.91 while keeping mismatch diagnostics).
   - **Delete `pretty_assertions`** (`kodecs-srt/Cargo.toml:50`, used in only `kodecs-srt/src/protocol/receiver/buffer/test.rs:1`): use `std::assert_eq!`.
   - **Delete `hex`** (`kodecs-srt/Cargo.toml:46`): replace 21 test-only `hex::decode(...)` calls with a ~6-line `#[cfg(test)] fn hex(s: &str) -> Vec<u8>` helper.
   - **Delete `rand_distr`** (`kodecs-srt/Cargo.toml:52`, used only for `Normal` in `src/tests/simulator.rs` and `src/tests/stateful.rs`): replace with a ~6-line Box-Muller normal sampler on `StdRng`.
3. **`kodecs-rtmp` dependency cuts and trims**:
   - **Delete `byteorder`** (`kodecs-rtmp/Cargo.toml:23`): migrate `src/messages/message_payload.rs`, `src/messages/types/{set_chunk_size,set_peer_bandwidth,user_control}.rs`, and the 3 test modules (`amf0/deserialization.rs`, `chunk_io/{deserializer,serializer}/test.rs`) to stdlib `from_be_bytes`/`to_be_bytes` and `bytes::Buf`/`BufMut`.
   - **Delete normal `rand`** (`kodecs-rtmp/Cargo.toml:25`): move `rand = "0.10.1"` to `[dev-dependencies]` (for doctests, `tests/interop.rs`, and `handshake/mod.rs` test helpers) and replace `StdRng::from_seed(seed)` in `kodecs-rtmp/src/handshake/mod.rs` with a ~15-line deterministic PRNG expanding the caller's `[u8; 32]` seed into P1's random bytes (keeping `from_seed`/`with_seed` deterministic and `p1_is_random_through_its_last_byte` green).
   - **Trim `proptest`** (`kodecs-rtmp/Cargo.toml:31`): set `proptest = { version = "1.12.0", default-features = false, features = ["std"] }`.
4. **Verification**:
   - Run `nix develop --command just ci`, `nix develop --command just interop`, and `nix develop --command just semver`.
   - Confirm `cargo tree -p kodecs-srt --no-dev-dependencies` drops `derive_more*`, `array-init`, `arraydeque`, `const-oid`, `getrandom`, and `syn v2`, and `cargo tree -p kodecs-rtmp --no-dev-dependencies` drops `byteorder` and `rand`.

## Related

- [Drop Flash Player 9 HMAC handshake and rind dependency from kodecs-rtmp](/quest/m2/kodecs-rtmp-drop-fp9-handshake.md) - also edits `kodecs-rtmp/src/handshake/mod.rs` and drops `rind`
