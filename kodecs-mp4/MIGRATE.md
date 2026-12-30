# Migrating kodecs-mp4

## kodecs-mp4 0.2 -> 0.3

- `fmp4::Mux::mp4_atom` is removed. Use `Mux::new(limits)`, which is the
  only fragment writer and emits CMAF's explicit `default-base-is-moof` flag.
- Fragment rows must have uniform field presence. Supply durations and
  composition offsets consistently when those columns are used.

The recording repair API still recognizes legacy recordings. This change only
removes the legacy fragment-writing mode and does not alter the repair path.
