# Checks share crate discovery with release. With no Rattle sources or manifests,
# these recipes return before even looking for the toolchain or its sandbox.
[doc("Fetch verified MIR, proving unpublished changes locally on x86-64 or ARM64 Linux, or ARM64 macOS.")]
rattle-check:
	python just/rattle.py check

[doc("Refresh tracked proof records and interpreter answers on x86-64 or ARM64 Linux, or ARM64 macOS.")]
rattle-prove:
	python just/rattle.py prove

[doc("Test materialized crates.io archives offline with plain Cargo.")]
[positional-arguments]
rattle-package *crates:
	python just/rattle.py package "$@"

# Only the protected main workflow runs the upload step, with credentials scoped to it.
[private]
[positional-arguments]
mir step="check" *crates:
	step=$1; shift; python just/rattle.py "mir-$step" "$@"
