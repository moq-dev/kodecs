# [S] Certify steady-state Opus encode/decode with Rattle no_more over Box

## Goal

Prove `kodecs-opus`'s steady-state encode, decode, concealment, reset, and DSP
paths `no_more` directly over `Box<T, Global>`—retiring PR
[#848](https://github.com/moq-dev/kodecs/pull/848)'s temporary 1-element-`Vec`
`State<T>` wrapper (along with its manual lemma and `Allows.antt` exemptions),
or replacing PR [#821](https://github.com/moq-dev/kodecs/pull/821)'s
crate-wide `allocations` default if `#848` does not land with `State<T>`—with
`fallible_allocations` scoped strictly to state constructors, `Drop` impls,
and interpreter entry points, closing
[#840](https://github.com/moq-dev/kodecs/issues/840).

Non-goals: changing `kodecs-opus`'s public Rust API or bit-exact RFC 6716 /
RFC 8251 output; eliminating heap allocation in codec state constructors or
`Streams`'s runtime-sized `Vec<OpusStream>`; removing the thin Rust `i16`
conversion-buffer growth in `kodecs-opus/src/safe/encoder.rs:168-182`; or
marking `Drop` impls `no_more` (unsound because `Box<T, Global>::drop`
deallocates via `Global::deallocate -> heap::deallocate -> unmap_pages`, which
is `on_world` per [kixel-ai/rattle#151](https://github.com/kixel-ai/rattle/pull/151)).

## Plan

Decided 2026-12-29 (`/quest-import` triage of `#840`):

- ✅ Track [#840](https://github.com/moq-dev/kodecs/issues/840) as a gated
  `[S]` quest waiting on
  [kixel-ai/rattle#144](https://github.com/kixel-ai/rattle/issues/144) so
  `quest unblocked` wakes it automatically once `Box<T, A>` deref/borrowing
  `no_effects` contracts ship in a pinned `snek` release, retiring `#848`'s
  temporary 1-element-`Vec` `State<T>` workaround (or upgrading `#821`'s
  `("", allocations)` default) while keeping constructors and `Drop` impls
  honestly at `fallible_allocations` per
  [kixel-ai/rattle#151](https://github.com/kixel-ai/rattle/pull/151)
  (rejected: folding into open PR `#848` or `#821`'s quests; folding into
  `bump-snek-v0-3-0`, since `snek-v0.3.0` is not waiting on `rattle#144`;
  closing `#840` before `#848`/`#821` land and `State<T>` is retired).

1. **Migrate or upgrade directly over `Box<T, Global>` once `rattle#144` ships
   in root `snek.toml`** (handling whichever outcome `#821` and `#848` land):
   - **If PR [#848](https://github.com/moq-dev/kodecs/pull/848) landed with
     the temporary 1-element-`Vec<T>` `State<T>` wrapper** in
     `kodecs-opus/src/opus.rt` (`ghost one: { length value ≡ 1 }`) and
     `opus-State-is_parametric` in `kodecs-opus/proofs/Invariants.antt`:
     - Replace all 7 `State<T>` fields back with direct `Box<T>` (defaulting
       to `Box<T, Global>`) initialized via `Box::try_new_in(..., Global).ok()?`:
       - `OpusEncoder`: `analysis`, `silk`, `celt`, `delay_buffer`, `pcm_buf`
         (`kodecs-opus/src/opus/encoder.rt:172-180,227-232`).
       - `OpusStream`: `celt`, `silk`
         (`kodecs-opus/src/opus/stream.rt:50-51,76-77`).
     - Delete `State<T>`, `state`, its `Deref`/`DerefMut` impls (and any now
       unused imports) from `kodecs-opus/src/opus.rt`, delete
       `opus-State-is_parametric` (and any now unused `length-map` import)
       from `kodecs-opus/proofs/Invariants.antt`, and drop the `opus::state`
       and `opus::State::impl-Drop` entries from
       `kodecs-opus/specs/Allows.antt`. This retires 7
       `Vec::try_reserve_exact`/`try_push` monomorphizations and saves
       112 bytes of struct header across `OpusEncoder` and `OpusStream`.
   - **If PR [#848](https://github.com/moq-dev/kodecs/pull/848) did not land
     `State<T>`** (e.g. PR [#821](https://github.com/moq-dev/kodecs/pull/821)
     left `kodecs-opus/specs/Allows.antt` at
     `[("", allocations), ("opus::rates::rank", no_more)]`, or `specs/` was
     not yet added):
     - Upgrade (or create) `kodecs-opus/specs/Allows.antt` directly over the
       existing `Box<T>` fields in
       `kodecs-opus/src/opus/encoder.rt:172-180,227-232` and
       `kodecs-opus/src/opus/stream.rt:50-51,76-77`.
     - Ensure `kodecs-opus/specs/Lib.antt` (`pub mod Allows`), `"/specs/**"`
       in `kodecs-opus/Cargo.toml:3-16`, and `"specs"` in
       `kodecs-opus/build.rs:47` are present.
2. **Enforce the exact sound `Allows.antt` boundary** (per
   [kixel-ai/rattle#151](https://github.com/kixel-ai/rattle/pull/151)):
   - Upstream [kixel-ai/rattle#144](https://github.com/kixel-ai/rattle/issues/144)
     fixes `Box<T, A>::{deref, deref_mut, as_ref, as_mut, leak}` via
     `limited_to (λ _ _. no_effects)` while explicitly keeping
     `Box<T, Global>::drop` at `fallible_allocations` because
     `Global::deallocate -> heap::deallocate -> unmap_pages` is `on_world`.
   - Set `kodecs-opus/specs/Allows.antt` to `("", no_more)` across the entire
     crate—certifying all steady-state encode, decode, concealment, reset,
     and DSP paths zero-alloc—and scope `fallible_allocations` strictly to the
     8 constructor, `Drop`, and interpreter entry points:
     - `"main"` (`kodecs-opus/src/main.rt:132-164`)
     - `"round_trip"` (`kodecs-opus/src/main.rt:80-116`)
     - `"opus::encoder::opus_encoder"` (`kodecs-opus/src/opus/encoder.rt:186-235`)
     - `"opus::encoder::OpusEncoder::impl-Drop"` (`kodecs-opus/src/opus/encoder.rt:155-183`)
     - `"opus::stream::opus_stream"` (`kodecs-opus/src/opus/stream.rt:69-87`)
     - `"opus::stream::OpusStream::impl-Drop"` (`kodecs-opus/src/opus/stream.rt:43-66`)
     - `"opus::player::impl-Streams::new"` (`kodecs-opus/src/opus/player.rt:167-174`)
     - `"opus::player::Streams::impl-Drop"` (`kodecs-opus/src/opus/player.rt:161-164`)
   - Do not weaken the root default away from `("", no_more)` and do not
     attempt to mark `Drop` impls `no_more`.
3. **Keep trust-boundary docs accurate**:
   - Update `kodecs-opus/README.md:79-90` (`## Verification and scope`) so it
     clearly separates the Rattle MIR proof (`no_more` across steady-state
     encode, decode, concealment, reset, and DSP over `Box<T, Global>`, with
     `fallible_allocations` scoped to state constructors and `Drop` impls)
     from the thin Rust `i16` conversion-buffer growth in
     `kodecs-opus/src/safe/encoder.rs:168-182` (and Rust wrapper setup in
     `kodecs-opus/src/safe/decoder.rs:121-134`), which remain tested rather
     than proven.
4. **Prove, test, and measure**:
   - Run `just rattle-prove` on x86-64 or ARM64 Linux and commit refreshed
     `kodecs-opus/mir/` records.
   - Run `nix develop --command just ci` and `just rattle-package` (verifying
     offline crates.io builds without `snek` on `PATH`).
   - Run `cargo test -p kodecs-opus --test alloc`
     (`kodecs-opus/tests/alloc.rs:50-232`, including the 256 KiB worker stack
     test `small_worker_stack` at `:200-215` and steady-state zero-alloc
     encode/decode/conceal/reset tests), `kodecs-opus-harness` 12/12 RFC 8251
     vectors (`kodecs-opus-harness/tests/vectors.rs`) and full parity suite,
     plus OOM (`Error::AllocFail` constructor paths in
     `kodecs-opus/src/safe/encoder.rs:75-84` and
     `kodecs-opus/src/safe/decoder.rs:121-134`, adding failing-allocator
     constructor OOM coverage in `kodecs-opus/tests/alloc.rs` if absent),
     reset (`kodecs-opus/tests/fec.rs`,
     `kodecs-opus-harness/tests/encode_mono_latch.rs`,
     `kodecs-opus-harness/tests/encode_random.rs`), and rollback/error-path
     (`kodecs-opus/src/opus/encoder.rt:791`,
     `kodecs-opus-harness/tests/encode_controls.rs`,
     `kodecs-opus-harness/tests/decode_edges.rs`) tests.
   - Measure before/after native (`opus-decode`, `opus-decode-encode`) and
     `wasm32 +simd128` (`opus-decode-simd128`, `opus-decode-encode-simd128`)
     binary sizes via `scripts/bench-size.sh`, confirming binary size savings
     when retiring `State<T>`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package` (x86-64/ARM64 Linux).

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#144](https://github.com/kixel-ai/rattle/issues/144) (give `Box<T, A>` deref/borrowing accessors exact `no_effects` contracts, tracked in `kixel-ai/rattle` `quest/m1/box-deref-no-effects-contracts.md`) merged and shipped in a `snek` release pinned by `kodecs`; verify with `gh issue view 144 -R kixel-ai/rattle` and root `snek.toml`.

## Related

- [kixel-ai/rattle#144](https://github.com/kixel-ai/rattle/issues/144) - `Box<T, A>` deref/borrowing `no_effects` contracts
- [#821](https://github.com/moq-dev/kodecs/pull/821) - `allows-zero-alloc` PR that split out `#840`
- [#848](https://github.com/moq-dev/kodecs/pull/848) - `opus-avx2-and-alloc-cleanup` PR introducing temporary 1-element-`Vec` `State<T>`

## Closes

- [#840](https://github.com/moq-dev/kodecs/issues/840)
