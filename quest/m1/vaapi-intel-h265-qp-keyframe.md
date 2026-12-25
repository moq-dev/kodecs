# [S] Fix Intel iHD H.265 low-QP keyframe test

## Goal

`just vaapi` passes on Intel iHD, with the H.265 quantizer ceiling either
honoured or documented as unsupported on that driver, while keeping the large
coded-buffer regression check effective.

## Plan

`a_noise_keyframe_at_a_low_qp_decodes_whole`
(`kodecs-vaapi/src/encode.rs:1630`, size assertion at `:1649`) fails on Intel
iHD at 326,501 bytes (below the 2 MB assertion; reproduced on
[#475](https://github.com/moq-dev/kodecs/pull/475) and
[#482](https://github.com/moq-dev/kodecs/pull/482), while AMD `radeonsi`
passes). `MAX_QP` (`kodecs-vaapi/src/encode.rs:87-94`) documents that Intel iHD
honours the quantizer ceiling, and `min_qp` / `max_qp` are sent in
`EncMiscParameterRateControl` at `kodecs-vaapi/src/encode.rs:689-705`.

Read the actual QP from the encoded H.265 keyframe bitstream on Intel iHD first
to separate an ignored QP ceiling (driver or parameter-wiring bug) from
test-content compression behavior:

- If iHD honours the H.265 QP ceiling when configured differently, fix the
  encoder.
- If iHD ignores the H.265 QP ceiling, document that limitation on `MAX_QP` and
  adjust the test so it still forces a coded buffer larger than the old 1.5 MB
  limit. Do not blindly lower the size threshold, which would neutralize the
  coded-buffer truncation regression check.

## Hosts

- linux - VA-API is Linux-only and requires Intel `iHD`
- x86_64 - requires an Intel VA-API render node (e.g., Arrow Lake on `desktop`)

## Closes

- [#379](https://github.com/moq-dev/kodecs/issues/379)

## Related

- [Nightly VA-API](/quest/m1/nightly-vaapi.md) - would stay red on Intel until fixed
- [Audit invariants](/quest/m2/audit-invariants.md) - references #379
