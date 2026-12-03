# [L] Audit invariants

## Goal

Run the `invariants` audit: `quest audit invariants` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

- At `5f1ed135d5b2eb9834d4389c082ca1b85992e365`, Linux `just verify` proved 121 items in `kodecs-h264-spike`. Check which crate now owns the parser proofs. The motion-compensation proof covers the caller's memory footprint; kernel outputs have separate differential tests.
- Exercise NVENC ownership on Linux, including the three driver tests on NVIDIA hardware. Check V4L2 capture retries with `just v4l2` on vivid.
- For Opus, compare against the pinned C libopus in the harness and check the status of Miri coverage of the transpiled core. For RTMP, feed a single chunk reader the writer's packets in send order, including empty bodies, changes of chunk size, timestamp wrap, and dropped media.
- These libraries keep stream state in memory. Recheck that assumption if a crate gains a persistent store.
- Use the latest completed test-coverage audit for changes in what the suite exercises.

## Audit

- invariants

## Scheduled

- 2026-12-09 - one week after the previous run
