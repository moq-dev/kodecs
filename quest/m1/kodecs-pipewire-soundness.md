# [L] Fix kodecs-pipewire's inherited soundness holes before first publish

## Goal

Safe code using `kodecs-pipewire` cannot cause a use-after-free, data race, or
null dereference. [#97](https://github.com/moq-dev/kodecs/pull/97) ports
pipewire-rs 0.10.1 unchanged apart from runtime loading, and the
[maintainer decision](https://github.com/moq-dev/kodecs/pull/97#issuecomment-7381534988)
landed it with the soundness holes upstream already has. This quest fixes every
one of them before the crate's first manual publish, so no unsound version ships.
Public API changes that soundness needs are in scope, and the crate stays
unpublished until this lands.

Findings, each a CodeRabbit thread on #97 or a `quest review` finding on its
head 522f996 (Codex 1-7, Claude 9). That review left only these and
Codex 8 open; #97 fixed Codex 8 (`timed_wait` reporting success on timeout) and
every other finding before landing. Non-soundness notes from its final review
are in [#115](https://github.com/moq-dev/kodecs/issues/115).

- Listeners outlive their owner and unlink through freed hook lists:
  [`ProxyListener`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781237978),
  [`registry::Listener`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781237997),
  [`StreamListener`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238069),
  and the core, node, and metadata listeners (Codex 1, Claude 9).
- Property borrows outlive native updates:
  [`Context::update_properties`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781237959),
  [`Stream::properties`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238020),
  and the [`PropertiesBox` header swap through `DerefMut`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781237972) (Codex 6).
- [Mapped buffer planes](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781237934)
  can be unmapped by renegotiation or teardown while Rust still borrows them,
  because `Buffer<'s>` lets the caller drive the loop (Codex 4). The dequeued
  buffer, its metadata (such as `Chunk`), and its payload must all stay valid
  for the whole Rust borrow, including across disconnect and renegotiation.
- Local (`!Send`) callbacks run off their owning thread: process callbacks under
  [`RT_PROCESS`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238013),
  and every local callback once `ThreadLoop::start` runs the loop (Codex 2).
- Stream callbacks [reenter](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238051)
  their own `FnMut` and data (Codex 3), or
  [drop their own listener](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238065)
  mid-dispatch. Every listener (registry, core, proxy, node, metadata, and
  stream) must keep its callback storage alive until dispatch returns, even
  when the callback removes its own listener.
- [`is_driving`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238033) and
  [`trigger_process`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4781238042)
  dereference a null node before `connect` (Codex 7).
- A listener can be leaked with `mem::forget`, skipping `Drop`, while it holds
  borrowed user data, so PipeWire later dispatches with stale data. Any
  registration that can outlive its handle must require `'static` user data.
- Proxies from `Registry::bind` and `Core::create_object_cstr` outlive their core (Codex 5).
- [`ThreadLoop::wait`](https://github.com/moq-dev/kodecs/pull/97#discussion_r4785675059),
  `timed_wait`, `timed_wait_full`, `signal`, and `accept` run without proof the
  caller holds that loop's lock, which PipeWire's wait protocol requires.

## Plan

- Each fix gets a test that would fail without it: a `compile_fail` doctest
  naming its expected error code (such as E0597 or E0277) beside a matching
  example that compiles and differs only in the bound under test (stable
  rustdoc doesn't check `compile_fail` error codes, so the compiling twin is
  what proves the cause), for a lifetime or `Send` bound, or a private-daemon
  test in `src/tests.rs` for runtime behavior.
- Prefer types that make misuse unrepresentable (listeners borrowing or owning
  their object, owned property snapshots, plane slices scoped to a mapping
  that stays valid for the whole borrow, a lock-guard argument for waits, a
  separate thread-safe callback API)
  over `unsafe` methods; use `unsafe` only where no safe shape fits.
- moq-video's switch to `kodecs-pipewire` then needs source changes. The PR
  lists them for moq-dev/moq's `video-pipewire-kodecs` quest.

## Hosts

- linux - the crate is empty elsewhere, and the tests need a PipeWire daemon
