# [M] Keep VA-API pictures valid and accounted for

## Goal

Safe `kodecs-vaapi` code cannot read a picture the decoder has already reused, and the
decoder never drops a picture or a whole input without an error.

## Plan

Found 2026-12-22 in source:

- **An export outlives its surface.** `ExportedFrame::descriptor` is a public field.
  Moving it out drops the hold on the surface, and the decoder then writes the next
  picture into memory the caller is still showing. Make it private, lend the layout and
  `BorrowedFd`s, and add `try_clone_fd` for a caller that takes that on itself.
- **`Image::derive_from`** can map a surface while a writable export of it is alive.
  Nothing outside the crate uses `Image`, so make it private. Delete `retile` and
  `Processor::with_display` too. The latter promises sharing a display with a decoder,
  which no public type offers.
- **One failed download loses the rest.** `take_frames` stops at the first error and
  drops every picture of the call. Drop only the one that failed and return the others
  in `DecodeError::frames`, from `flush` too. None stay queued, so a surface that never
  downloads cannot block later pictures or pile up.
- **Length-prefixed input is silence.** An access unit with no start code logs a
  warning and returns no pictures. Return an error.
- **`Processor` never forgets a size.** Its surface pools and contexts are kept for
  every size it has seen, so a source that keeps resizing grows GPU memory. Keep only
  the sizes in use.
- `framerate` overflows when doubled from 2^31 (`encode.rs`), and
  `VA_STATUS_ERROR_DECODING_ERROR` is documented but not exported.

Keep: a framerate of 0 as "unknown", variable bitrate on Intel's iHD and constant
elsewhere, packed headers, the doubled coded buffer, and trying each GPU in turn.

Add a test for each, see it fail first, and run `just vaapi`. These break the public
API, so they land with a `!` title. Check the result by building moq-video against this
branch with an untracked patch.

## Hosts

- linux - `just vaapi` needs an Intel or AMD GPU

## Related

- [Encode and probe results](/quest/m2/kodecs-vaapi-api.md) - the same crate's missing answers
