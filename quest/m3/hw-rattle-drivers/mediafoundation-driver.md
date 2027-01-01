# [M] Rewrite kodecs-mediafoundation Windows COM/D3D11 FFI driver into native Rattle

## Goal

Replace the remaining Windows Rust FFI shell in `kodecs-mediafoundation`
(`mf/encode.rs` 609 LOC, `mf.rs` 344 LOC, `mf/d3d11.rs` 320 LOC,
`mf/decode.rs` 271 LOC, `mf/events.rs` 112 LOC — dropping `windows`,
`windows-core`, and `thiserror`) with a pure native Rattle zero-header driver
module (`#[cfg(target_os = "windows")]`) binding `mfplat.dll`, `d3d11.dll`,
`dxgi.dll`, and COM interface vtables (`IMFTransform`, `IMFMediaEventGenerator`,
`ID3D11Device`, `ID3D11Texture2D`, `IMFDXGIDeviceManager`) directly via
`#[repr(C)]` vtable structs, `extern "system" fn` pointers, and runtime
`LoadLibraryW`/`GetProcAddress` (zero Windows SDK headers or C/C++ compiler
required by downstream `cargo build`), with guaranteed uninit-buffer safety,
`Map`/`Unmap` RAII guards, and `IUnknown::Release` fencing, published to
crates.io via `snek`/`mir2rs` with zero hand-written `src/*.rs`.

Non-goals: requiring Windows SDK C/C++ headers or a C++ compiler during
downstream `cargo build` (keep `x86_64-pc-windows-gnu` cross-checks working);
dropping D3D11 texture input/output (`Encoder::open_d3d11`, `Texture::to_nv12`),
bounded async MFT event waits, or non-Windows cross-check stubs. (Replacing
`&windows::Win32::Graphics::Direct3D11::ID3D11Device` in `Encoder::open_d3d11`
with a zero-dependency raw/opaque COM pointer interop type is an intentional
`0.x` breaking change marked `!`.)

## Plan

1. **Port Windows Media Foundation / D3D11 / DXGI COM vtable bindings directly into native Rattle**:
   - Declare the minimal `#[repr(C)]` COM vtable structs (`IUnknownVtbl`,
     `IMFTransformVtbl`, `IMFMediaEventGeneratorVtbl`, `ID3D11DeviceVtbl`,
     `ID3D11Texture2DVtbl`, `IMFDXGIDeviceManagerVtbl`) with `extern "system" fn`
     entries and runtime `LoadLibraryW`/`GetProcAddress` for `mfplat.dll`,
     `mfuuid`, `d3d11.dll`, and `dxgi.dll` directly in `.rt` (zero C/C++ build
     step or Windows SDK headers), with explicit `imports.axioms`.
   - Port `mf/{encode,decode,d3d11,events,mod}.rs` session orchestration into
     `.rt` with linear handle ownership, uninit-safe buffer writes, and scoped
     `Map`/`Unmap` cleanup (preserving all fixes from
     [mediafoundation-uninit-ub](/quest/m1/mediafoundation-uninit-ub.md)).
   - Replace `Encoder::open_d3d11`'s `windows::ID3D11Device` parameter with a
     zero-dependency raw COM pointer interop handle (`D3D11DevicePtr`, marking
     the PR `!` for `0.x`), delete `kodecs-mediafoundation/src/*.rs`, and
     remove `windows`, `windows-core`, and `thiserror` from
     `kodecs-mediafoundation/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-mediafoundation/mir/` records.
   - Run `nix develop --command just ci` (including `x86_64-pc-windows-gnu`
     cross-check without Windows SDK headers),
     `just rattle-package kodecs-mediafoundation`, and live Windows MSVC
     hardware tests on a Windows runner.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package kodecs-mediafoundation`.
- windows - run live Media Foundation + D3D11 hardware H.264/H.265 tests.

## Required

- [mediafoundation-uninit-ub](/quest/m1/mediafoundation-uninit-ub.md) - settles COM buffer uninit safety and `Map`/`Unmap` invariants first
- [kodecs-mediafoundation-core](/quest/m2/hw-portable-cores/kodecs-mediafoundation-core.md) - extracts portable framing/policy/validation into `.rt` first

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`extern "system"` / Win64 ABI + indirect COM vtable `extern "system" fn` calls) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (multi-OS `#[cfg(target_os = "windows")]` + `LoadLibraryW`/`GetProcAddress`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` / `extern "system"` emission in materialized crates.io packages) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`
