#!/usr/bin/env bash
# Loads the kernel's virtual camera, vivid, and virtual codec, vicodec, on a GitHub-hosted Ubuntu
# runner, for the tests that stream through them: a module load no merge queue runner should make.
# Azure kernels from 7.0 ship both in the base modules package and have no linux-modules-extra;
# older ones split them out there.
set -euo pipefail
if ! modinfo vivid vicodec > /dev/null 2>&1; then
	sudo apt-get update
	sudo apt-get install -y "linux-modules-extra-$(uname -r)"
fi
# Two cameras: a single-planar one, as webcams are, and a multi-planar one.
sudo modprobe vivid n_devs=2 multiplanar=1,2
# Multi-planar, as hardware codecs are.
sudo modprobe vicodec multiplanar=1
sudo udevadm settle
# The runner user is not in the video group.
sudo chmod a+rw /dev/video*
