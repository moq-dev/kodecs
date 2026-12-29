# Fuzzing kodecs-flv

The targets exercise complete bare media and script bodies as well as FLV
headers and tags split into incremental chunks. Run them from the workspace root:

```bash
nix develop --command just fuzz flv_demux
nix develop --command just fuzz flv_media
nix develop --command just fuzz flv_script
```

The file target varies the visible prefix, checks that errors preserve the
cursor, and re-encodes each complete record. The two bare-body targets check
that each accepted message encodes byte for byte. Add minimized failures to
the unit tests as regression vectors.
