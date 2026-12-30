# [S] Make the release-gating suite reference pass on main

## Goal

The release-gating `quest.toml` test `reference` passes again in `main`'s scheduled runs. Fix its cause and delete
this quest, or delete it to accept the failure with the decision recorded in that pull request. quest-land
filed it from a red scheduled run and adds each new failing unit or test here; a later green run deletes nothing.

## Plan

Failing units and tests:

- `reference`

Failed scheduled runs:

- [Nightly run 52774743321 attempt 1](https://github.com/moq-dev/kodecs/actions/runs/52774743321) at `55b84abbe833dd56e87fa80e079dd0eaf8abec64`: [Full Linux gate](https://github.com/moq-dev/kodecs/actions/runs/52774743321/job/163348275975)
