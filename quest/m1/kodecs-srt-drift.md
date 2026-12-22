# [S] SRT follows a drifting peer clock through jitter

## Goal

`kodecs-srt`'s receiver corrects for a peer clock running fast or slow at any
network jitter it can play through, so playout delay stays near the configured
latency for the life of a connection.

## Plan

`protocol/receiver/time.rs` averages 1,000 samples and then discards the window
when their standard deviation exceeds 5 ms. The average of 1,000 samples is far
more certain than any one of them, so the check rejects good estimates and the
clocks drift apart. Measured 2026-12-21 with a peer 100 ppm off for one hour:

| Jitter | Error after an hour |
| --- | ---: |
| ±8 ms | 9 ms |
| ±10 ms | 375 ms |

Judge the mean by its standard error (deviation over the square root of the
sample count) instead of by the deviation. Jitter is not independent from packet
to packet, so check the choice against correlated jitter and one-sided queueing
delay as well as uniform noise. A step change in delay must not be followed as
drift within one window.

An existing property test asserts that a noisy window is discarded. Replace it
with one asserting that the error stays bounded over simulated hours across
drift, jitter, and seeds.

## Related

- [Loss recovery](/quest/m1/kodecs-srt-loss-recovery.md) - the other SRT playout fault
