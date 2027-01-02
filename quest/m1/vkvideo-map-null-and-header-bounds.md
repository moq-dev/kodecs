# [XS] Guard Vulkan Video vkMapMemory null pointers and bound parameter-set header sizes

## Goal

Close two remaining FFI soundness/resource-bound holes in `kodecs-vkvideo`
left after `#1044`:
1. **`Buffer::map` (`kodecs-vkvideo/src/resources.rs:305-315`)** does not check
   `data.is_null()` on the pointer returned by `vkMapMemory` before `Mapping`
   passes it to `slice::from_raw_parts` / `slice::from_raw_parts_mut`
   (`resources.rs:265, 286`), risking immediate UB on a misbehaving driver.
2. **`Session::create_parameters` (`kodecs-vkvideo/src/session.rs:339`)**
   allocates `vec![0u8; size]` directly from `vkGetEncodedVideoSessionParametersKHR`
   without bounding `size` against `MAX_HEADER_BYTES` / `isize::MAX` (and
   `session.rs:127` uses unchecked `.next_multiple_of(alignment)` instead of
   `checked_next_multiple_of`).

Non-goals: adding Vulkan Video decode (owned by
[vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md), PR `#1064`)
or extracting the portable Rattle core (owned by
[kodecs-vkvideo-core](/quest/m2/hw-portable-cores/kodecs-vkvideo-core.md)).

## Plan

1. **Check `data.is_null()` in `Buffer::map` (`kodecs-vkvideo/src/resources.rs:305-315`)**:
   - If `vkMapMemory` returns `VK_SUCCESS` with a null pointer, unmap (or return
     `Err` cleanly without constructing `Mapping`) and add a mock-driver unit
     test exercising `Buffer::map` returning null under Miri.
2. **Bound driver-reported sizes (`kodecs-vkvideo/src/session.rs:127, 339`)**:
   - Reject `size == 0` or `size > MAX_HEADER_BYTES` (and `isize::MAX`) before
     allocating `headers` in `Session::create_parameters`, using fallible
     `try_reserve_exact`.
   - Switch `session.rs:127` from `.next_multiple_of(alignment)` to
     `.checked_next_multiple_of(alignment)` returning a typed error on overflow.
   - Add mock-driver regression tests for oversized parameter-set headers.
3. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-vkvideo`, and
     `just vkvideo` if a Vulkan Video GPU is present (else note the gap per
     `AGENTS.md`).

## Hosts

- linux - run `just ci` and `just miri kodecs-vkvideo`.

## Related

- [vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md) - also edits `kodecs-vkvideo/src/session.rs` in `#1064`
- [kodecs-vkvideo-core](/quest/m2/hw-portable-cores/kodecs-vkvideo-core.md) - moves portable `kodecs-vkvideo` bounds logic into `.rt`
