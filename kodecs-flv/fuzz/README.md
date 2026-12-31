# Fuzzing kodecs-flv

The targets exercise complete bare media and script bodies as well as FLV
headers and tags split into incremental chunks. Run them from the workspace root:

```bash
nix develop --command just fuzz flv_demux
nix develop --command just fuzz flv_media
nix develop --command just fuzz flv_script
```

The file target varies the visible prefix, checks that errors preserve the
cursor, and re-encodes each complete record. It also checks typed bodies via
`Tag::parse_body`. The bare-body targets check that each accepted audio,
video, or script message encodes byte for byte. The bodies live in
`tests/support/`. `tests/fuzz.rs` runs them on stable over a seed for each
format, and over every file in `fuzz/regressions/<target>/`: add minimized
failures there.
