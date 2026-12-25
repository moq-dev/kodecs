# [S] Apply full left and top crop in NVDEC

## Goal

NVDEC decoded pictures apply the stream's full left and top crop instead of
silently exposing hidden edges, and `CVFC1_Sony_C` leaves the known-failure list
in `kodecs-nvenc/tests/nvdec.rs`.

## Plan

NVDEC's parser reports zero left and top cropping in
`CUVIDEOFORMAT::display_area`, so left/top-cropped streams silently return wrong
dimensions with hidden columns and rows still attached. This is currently
documented as a limitation on `Decoder` (`kodecs-nvenc/src/decode.rs:158-159`)
and in `kodecs-nvenc/README.md:31-32`, and listed in `FAILS` at
`kodecs-nvenc/tests/nvdec.rs:20`. (VA-API refuses left/top-cropped streams at
`kodecs-vaapi/src/decode.rs:1220`, `kodecs-vaapi/src/decode/h265.rs:644`, and
`kodecs-vaapi/src/decode/conformance.rs:20`.)

Crop enters at `kodecs-nvenc/src/decode/state.rs:123`, and `Geometry::new`
(`kodecs-nvenc/src/decode/hardware.rs:77`) already accepts non-zero left and top
crop coordinates and passes them to `CUVIDDECODECREATEINFO` and
`CUVIDRECONFIGUREDECODERINFO`. Refusing left/top crop would require the same SPS
parsing anyway, so fix it directly:

- Add `kodecs-h264` (`default-features = false`, syntax only) and `kodecs-h265`
  to `kodecs-nvenc/Cargo.toml` (`moq-video` already depends on both).
- In the sequence callback (`kodecs-nvenc/src/decode/state.rs`), when
  `format.seqhdr_data_length > 0`, bounds-check `seqhdr_data_length` against the
  fixed 1,024-byte `CUVIDEOFORMATEX::raw_seqhdr_data` array
  (`kodecs-nvenc/src/sys/headers/nvcuvid.h:255`) before slicing it.
- Parse the H.264 SPS (`kodecs-h264/src/syntax/sps.rs:791`, `Sps::crop`) or
  H.265 SPS (`kodecs-h265/src/sps.rs:319-328`, `conf_win_*_offset` converted to
  luma samples) and pass the full `[left, top, right, bottom]` display rectangle
  to `Geometry::new`.
- Remove `CVFC1_Sony_C` from `FAILS` in `kodecs-nvenc/tests/nvdec.rs:20`, update
  the limitation docs in `kodecs-nvenc/src/decode.rs` and
  `kodecs-nvenc/README.md`, add offline mock coverage for left/top crop and
  `seqhdr_data_length` bounds in `kodecs-nvenc/src/decode/test.rs`, and verify
  `just nvidia` on a real NVIDIA GPU.

## Hosts

- linux - `kodecs-nvenc` loads the NVIDIA driver only on Linux
- x86_64 - requires an NVIDIA GPU to verify `kodecs-nvenc/tests/nvdec.rs`

## Closes

- [#484](https://github.com/moq-dev/kodecs/issues/484)
