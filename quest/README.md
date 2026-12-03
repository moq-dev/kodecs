# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing or publishing, and fixes that cannot wait.
m1 holds everything else, kodecs-h264's harness and decoder
included; its real-time encoder (m2) and offline compression (m3) follow the
decoder ([kodecs-h264](/quest/m1/kodecs-h264/README.md)). Moving each crate
in from moq-dev/moq is planned in that repository's quest tree
(`quest/m2/kodecs/`), not here.
