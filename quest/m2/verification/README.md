# Verification, fuzzing, and benchmarking groundwork

## Goal

Give `kodecs`'s codecs, protocols, and Linux FFI crates the formal refinement
proofs, fuzz targets, Miri/sanitizer jobs, virtual-kernel and live-peer interop
tests, and kernel microbenchmarks needed to optimize aggressively without
weakening correctness or slowing the merge queue (`just ci`).
