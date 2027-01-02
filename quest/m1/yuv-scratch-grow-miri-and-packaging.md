# [S] Fix kodecs-yuv Scratch::grow shrink bug, Order::Vertical Miri gap, and crate packaging metadata

## Goal

Fix three concrete issues uncovered in `#1043`, `#1047`, and `#1061`:
1. **`Scratch::grow()` silently shrinks the other buffer
   (`kodecs-yuv/src/resize.rt:163-170`)**: when `self.sums.len() < sums ||
   self.rows.len() < bytes`, `Scratch::grow` replaces `*self` with
   `Scratch::new(sums, bytes)?` — shrinking whichever buffer was already larger
   and causing repeated reallocation churn on alternating callers.
2. **Zero Miri coverage on `Order::Vertical`, `YuvScaler` Mitchell/Lanczos3,
   and `Scratch::grow` OOM atomicity (`just/gate.just:958`)**: `just miri
   kodecs-yuv` runs only `--test conversion` (never `--lib`), and
   `tests/conversion.rs` never exercises `Order::Vertical` (`lines(..., false)`)
   on either 64-bit or 32-bit targets.
3. **Crate packaging omissions (`kodecs-yuv/Cargo.toml`,
   `kodecs-videotoolbox/Cargo.toml`)**: `kodecs-yuv/Cargo.toml` omits
   `"/examples/**"`, `"/CHANGELOG.md"`, `keywords`, and `categories` and
   hardcodes `"/LICENSE-APACHE"`/`"/LICENSE-MIT"` instead of `"/LICENSE*"`;
   `kodecs-videotoolbox/Cargo.toml` omits `readme = "README.md"`.

Non-goals: vectorizing Q26 or eliminating `Order::Bands` double transposes
(owned by [yuv-bandwidth-and-q26-simd](/quest/m2/physics-limits/yuv-bandwidth-and-q26-simd.md));
or adding `Packed::Bgr`/`Format::Uyvy` (owned by
[yuv-bgr-and-uyvy-formats](/quest/m2/yuv-bgr-and-uyvy-formats.md)).

## Plan

1. **Make `Scratch::grow()` monotonic (`kodecs-yuv/src/resize.rt:163-170`)**:
   - Grow to `sums.max(self.sums.len())` and `bytes.max(self.rows.len())`
     (only reallocating buffers that actually need to grow while preserving the
     `ensures { (e : _) → result ≡ Err e → self.new ≡ self.old }` OOM-atomicity
     postcondition).
   - Add a unit test for succeeding asymmetric growth `(large_sums, small_bytes)`
     followed by `(small_sums, large_bytes)` verifying neither buffer shrinks.
2. **Close `just miri kodecs-yuv` blind spots (`just/gate.just:958`, `kodecs-yuv/tests/conversion.rs`)**:
   - Add small, Miri-fast coverage of `Order::Vertical` (`lines(..., false)`),
     `YuvScaler` with `Mitchell`/`Lanczos3`, and
     `refused_scratch_growth_keeps_scaler_usable` (either in `tests/conversion.rs`
     or by running targeted `--lib` tests alongside `--test conversion`) so
     both 64-bit and 32-bit `armv7` Miri execute every `resize.rt` path.
3. **Fix packaging metadata (`kodecs-yuv/Cargo.toml`, `kodecs-videotoolbox/Cargo.toml`)**:
   - Switch `kodecs-yuv/Cargo.toml` `include` to `"/LICENSE*"`, add
     `"/CHANGELOG.md"` and `"/examples/**"`, and set `keywords` and
     `categories`.
   - Add `readme = "README.md"` to `kodecs-videotoolbox/Cargo.toml`.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-yuv/mir/`
     records.
   - Run `nix develop --command just ci`, `just miri kodecs-yuv`,
     `just semver kodecs-yuv`, and `just rattle-package kodecs-yuv kodecs-videotoolbox`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-yuv`, `just semver`, and `just rattle-package`.

## Related

- [yuv-bandwidth-and-q26-simd](/quest/m2/physics-limits/yuv-bandwidth-and-q26-simd.md) - Q26 SIMD and `Order::Bands` optimization
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - enforces `Cargo.toml` packaging and SPDX/license invariants mechanically
