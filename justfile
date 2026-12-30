#!/usr/bin/env just --justfile

export RUST_BACKTRACE := "1"

# List the available recipes.
default:
	just --list

import 'just/gate.just'
import 'just/hw.just'
import 'just/nightly.just'
import 'just/fuzz.just'
import 'just/rattle.just'
import 'just/demo.just'
import 'just/site.just'
