# Checks share crate discovery with release. With no Rattle sources or manifests,
# these recipes return before even looking for the toolchain or its sandbox.
[doc("Fetch verified MIR, proving unpublished changes locally on x86-64 or ARM64 Linux.")]
rattle-check:
	python just/rattle.py check

[doc("Refresh tracked proof records and interpreter answers on x86-64 or ARM64 Linux.")]
rattle-prove:
	python just/rattle.py prove

[doc("Test materialized crates.io archives offline with plain Cargo.")]
rattle-package:
	python just/rattle.py package

# Only the protected main workflow runs the upload step, with credentials scoped to it.
[private]
mir step="check":
	python just/rattle.py {{quote("mir-" + step)}}
