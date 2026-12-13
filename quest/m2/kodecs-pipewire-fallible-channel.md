# [XS] Return an error from kodecs-pipewire channel creation

## Goal

`kodecs_pipewire::channel::channel()` asserts that `eventfd` succeeded, so a
long-running process at `RLIMIT_NOFILE` panics with EMFILE instead of getting an
error, the same runtime failure
[moq-dev/kodecs#301](https://github.com/moq-dev/kodecs/pull/301) turned into a
`Result` for `Loop::add_io` and `Receiver::attach`. Make `channel()` return
`Result<(Sender<T>, Receiver<T>), Error>` carrying the errno. This breaks the
public API, so it lands with a `!` title.
