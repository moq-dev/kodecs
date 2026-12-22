# [L] Read one crate in full, hunting for bugs

## Goal

Every line of one crate has been read by someone looking for bugs, each suspected
bug was reproduced or dropped, and the next crate is named for the next run.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ One crate a week, in rotation, while the seven broader audits go monthly
  (rejected: keeping those weekly). Those track counts and baselines. Reading for
  bugs on 2026-12-21 found pictures returned damaged after a loss in the H.264
  decoder, SRT resending packets that had arrived, and VA-API repeating `frame_num`
  gaps.

Order: **kodecs-pipewire** (first run; its pod, dict, node, proxy, registry, core,
context, metadata, and properties modules have had no full read), kodecs-h265,
kodecs-mpegts, kodecs-vaapi, kodecs-rtmp, kodecs-opus, kodecs-h264, kodecs-srt,
kodecs-nvenc, kodecs-v4l, kodecs-alsa. Skip ahead to a crate that has just changed a
lot, and say why.

Each run:

- Read the crate against its specification or driver documentation and its main
  caller in moq-dev/moq. Look for wrong results, panics, unbounded work or memory,
  races, unsound `unsafe`, and docs that promise something else.
- Reproduce each suspected bug with a failing test or a measurement. Do not report
  one that you could not reproduce, except unsoundness argued from the code.
- Report anything a remote peer can use to harm a user as a private draft advisory,
  never in the pull request, a quest, or an issue.
- Fix small bugs in the run's own pull request with their tests. File an issue for
  each larger one, with its reproduction.
- List the files read and what held up, so the next read of this crate starts from
  what changed.

The run's pull request rewrites this quest for the next crate, scheduled a week
later. Recurrence ends when a full rotation finds no bugs.

## Role

- advice

## Hosts

- linux

## Scheduled

- 2026-12-28 - first run
