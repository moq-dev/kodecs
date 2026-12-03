# [XS] kodecs-vaapi has every ChromeOS fix it needs

## Goal

`kodecs-vaapi` carries every fix that
[chromeos/cros-libva](https://github.com/chromeos/cros-libva) and
[chromeos/cros-codecs](https://github.com/chromeos/cros-codecs) have landed
since the last check, for the code it vendors, each ported with its test or
recorded as not applying.

## Plan

Repeat once per MoQ release cycle. Compare the ChromeOS default branches and
their advisories against the Discord baselines and last checked heads in the
crate README. Port applicable correctness and security fixes with tests,
record anything ruled out, and preserve the Discord additions.

## Waiting

- moq-dev/moq: the next cycle starts after the 0.22 release cut. Check the version of `hang` on the release branch.
