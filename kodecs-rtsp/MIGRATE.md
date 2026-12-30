# Migrating kodecs-rtsp

## kodecs-rtsp 0.2 -> 0.3

- `Error` is now `#[non_exhaustive]`. Add a wildcard arm to exhaustive matches.
- `Error` has a new variant, `OutOfMemory`, returned when an allocation fails.
