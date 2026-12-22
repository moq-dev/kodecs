# [M] The H.264 decoder recovers from loss and joins at recovery points

## Goal

After a lost picture, `kodecs-h264`'s decoder refuses every picture that could
depend on it, until an IDR picture or a recovery point, and never returns a
damaged picture as `Ok`. It also starts at an I picture whose recovery point SEI
has `recovery_frame_cnt` 0, so an open-GOP stream can be joined, or resumed after
a loss, at any such picture. Existing conformance output stays bit-exact.

## Plan

Two gaps, reproduced 2026-12-21:

- **Damage returned as `Ok`.** A refused `frame_num` gap
  (`kodecs-h264/src/decode/decoder.rs`, `start`) leaves `prev_ref_frame_num`
  where it was, so a later picture whose `frame_num` happens to match is
  accepted. Dropping frame 10 of 50 from our own encoder returned `Reference` for
  frames 11 to 24, then `Ok` for 25 to 49 at 14 to 15 dB against the encoder's
  reconstruction. That breaks the documented promise to resume at the next
  picture that needs nothing the error lost.
- **No start without an IDR.** `start` returns `Reference` for any picture that
  is not IDR when no sequence is active, and recovery point SEI is ignored. An
  x264 open-GOP stream joined at its second group decoded 0 of 90 pictures. With
  one group dropped it decoded 27 of the next 60, by a `frame_num` coincidence.
  Periodic intra refresh decoded none.

moq-mux already marks recovery points as keyframes
(`rs/moq-mux/src/codec/h264/split.rs`), and this is moq-video's default software
decoder, so a subscriber can be handed a group it refuses.

Steps, each a commit:

1. Latch a "reference lost" state on a refused gap or a damaged reference picture.
   While it is set, P and B pictures return `Reference`. An IDR picture clears it.
2. Parse the recovery point SEI (D.2.8). With `recovery_frame_cnt` 0, an I
   picture starts a sequence, or clears the latch, and takes its `frame_num` as
   the previous reference. Leading pictures that precede it in output order and
   refer across it still return `Reference`.
3. Test with a dropped picture at every position of a short closed-GOP and
   open-GOP stream: each returned picture must match the undamaged decode
   exactly.

Intra refresh (`recovery_frame_cnt` above 0) needs placeholder reference pictures
and a way to mark pictures as not yet clean, so it stays out. It follows
[MoQ's intra refresh work](https://github.com/moq-dev/moq/tree/main/quest/m4/intra-refresh).

Verus covers the reference picture management this touches. Keep its proofs
passing without extending the proven surface.

## Related

- [Decoder configuration](/quest/m1/kodecs-h264/decoder/config.md) - edits the same decoder state
- [VA-API conformance](/quest/m1/kodecs-vaapi-conformance.md) - has the matching `frame_num` gap bug
