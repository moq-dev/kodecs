# Captures

Transport streams cut from
[moq-dev/moq's test data](https://github.com/moq-dev/moq/tree/main/rs/moq-mux/src/container/ts/test_data),
whose importer this crate came from. `fuzz::seeds()` embeds them, so the fuzzer starts from real
tables, clocks and pictures.

| File | Kept |
| --- | --- |
| `kyrion_dirtystart.ts`, `kyrion_mpeg2av_ac3.ts` | the 24 opening packets, 120 from the first PAT, then only later table and cue packets |
| `gst480i.ts` | the first 60 packets, then only cues |
| `ac3.ts` | the first 30 packets |
| `opus_5_1.ts`, `poc-avc.ts`, `poc-hevc.ts` | everything |

Keep each to a few dozen kilobytes, since every target replays them in `just test`.
