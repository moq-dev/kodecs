# Migrating kodecs-mp4

## kodecs-mp4 0.2 -> 0.3

- `fmp4::Mux::mp4_atom` is removed. Use `Mux::new(limits)`, which is the
  only fragment writer and emits CMAF's explicit `default-base-is-moof` flag.
- Fragment rows must have uniform field presence. Supply durations and
  composition offsets consistently when those columns are used.

- The `moov` updates before one fragment share `Limits::metadata`, in both
  `mp4::Writer::fragment` and `mp4::Repair`. Raise the limit if several updates
  only fit one by one.
- `mp4::Indexer::new` refuses more than 128 MiB of metadata. Use
  `Indexer::with_limits` to accept more. `Index::parse` has no such limit.

The recording repair API still recognizes legacy recordings.
