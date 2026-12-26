# The queue can prove a new digest before it exists in R2. Proof also checks the
# tracked hashes and interpreter answers. Other hosts can only fetch verified MIR.
[doc("Check Rattle proofs on x86-64 Linux or fetch the pinned MIR elsewhere.")]
rattle-check:
	#!/usr/bin/env bash
	set -euo pipefail
	if [[ $(uname -sm) == "Linux x86_64" ]]; then
		snek toolchain
		snek prove --check
	fi
	snek fetch

[doc("Refresh the MIR hashes and interpreter answers after editing Rattle on x86-64 Linux.")]
rattle-prove:
	#!/usr/bin/env bash
	set -euo pipefail
	if [[ $(uname -sm) != "Linux x86_64" ]]; then
		echo "rattle-prove requires x86-64 Linux" >&2
		exit 1
	fi
	snek toolchain
	snek prove --write

# Materialization is temporary. Only Cargo's release archive keeps the generated Rust.
[doc("Pack and test the standalone H.265 crate offline, without snek.")]
rattle-package:
	#!/usr/bin/env bash
	set -euo pipefail
	test ! -e rattle/kodecs_h265/src/generated
	trap 'rm -rf rattle/kodecs_h265/src/generated' EXIT
	snek rs materialize kodecs_h265
	snek rs verify-package kodecs_h265
