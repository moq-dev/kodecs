#!/usr/bin/env bash
# Regenerate the Linux NVENC and NVDEC bindings from ../headers, adapted from
# upstream's src/sys/linux_sys/bindgen.sh. The NVDEC headers include CUDA's
# cuda.h, whose license forbids redistribution, so this downloads it.
# Needs bindgen-cli 0.65.1 on PATH (newer versions reformat the whole output),
# curl, xz, rustfmt, and Nix's clang:
#
#   cargo install --locked --root .tmp/bindgen bindgen-cli --version 0.65.1
#   nix shell nixpkgs#clang nixpkgs#rustfmt nixpkgs#xz \
#     --command bash -c 'PATH="$PWD/.tmp/bindgen/bin:$PATH" kodecs-nvenc/src/sys/linux_sys/bindgen.sh'
#
# Output matches the vendored files up to rustfmt version differences, so
# review the diff and keep only semantic changes.
set -euo pipefail
cd "$(dirname "$0")"

# Ask Nix's clang wrapper for both: the store may hold others, even for another architecture.
if [[ -z "${LIBCLANG_PATH:-}" ]]; then
	LIBCLANG_PATH="$(dirname "$(clang -print-file-name=libclang.so)")"
	export LIBCLANG_PATH
fi
if [[ -z "${BINDGEN_EXTRA_CLANG_ARGS:-}" ]]; then
	wrapper="$(dirname "$(dirname "$(readlink -f "$(command -v clang)")")")"
	glibc="$(< "$wrapper/nix-support/orig-libc-dev")"
	BINDGEN_EXTRA_CLANG_ARGS="-isystem $(clang -print-resource-dir)/include -isystem $glibc/include"
	export BINDGEN_EXTRA_CLANG_ARGS
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# cuda.h from CUDA 12.2, the version Cargo.toml selects for cudarc. The hash is the one in
# NVIDIA's redistrib_12.2.2.json; the header is the same for every architecture.
cuda=cuda_cudart-linux-x86_64-12.2.140-archive
curl -fsSL -o "$tmp/cuda.tar.xz" \
	"https://developer.download.nvidia.com/compute/cuda/redist/cuda_cudart/linux-x86_64/$cuda.tar.xz"
echo "baebd331249bca0edf36776ead90e6b2024ffee01ea26cd9dd07344bebeaff08  $tmp/cuda.tar.xz" | sha256sum -c --quiet
tar -xJf "$tmp/cuda.tar.xz" -C "$tmp" --strip-components=1 "$cuda/include/cuda.h"

# Format with rustfmt's defaults, not the repository's style.
echo 'edition = "2018"' > "$tmp/rustfmt.toml"

# Every enum is an integer newtype, not a Rust enum: a driver newer than these
# headers may write values they do not list, and the zero-filled `Default`s
# hold 0 in enums with no zero variant; either would be undefined behavior in
# a Rust enum. One rule for every enum leaves nothing to audit per SDK bump.
common=(
	--default-enum-style=newtype
	--no-doc-comments
	--with-derive-default
	--with-derive-eq
	--with-derive-hash
	--with-derive-ord
	--use-core
	--merge-extern-blocks
	--sort-semantically
	--rustfmt-configuration-file "$tmp/rustfmt.toml"
)

bindgen \
	--allowlist-type 'cudaVideo.*' \
	--allowlist-type 'cuvid.*' \
	--allowlist-type 'CUVID.*' \
	--allowlist-function 'cuvid.*' \
	--allowlist-var '[IPBS]_VOP' \
	--allowlist-var 'cuvid.*' \
	--blocklist-file '.*/cuda\.h' \
	--blocklist-file '.*/std.*\.h' \
	--must-use-type CUresult \
	--must-use-type cuvidDecodeStatus \
	"${common[@]}" \
	--output cuviddec.rs ../headers/cuviddec.h -- -I "$tmp/include"

bindgen \
	--allowlist-type 'CU.*' \
	--allowlist-type 'cudaVideo.*' \
	--allowlist-type 'cudaAudio.*' \
	--allowlist-type 'HEVC.*' \
	--allowlist-function 'cuvid.*' \
	--allowlist-var MAX_CLOCK_TS \
	--blocklist-file '.*/cuda\.h' \
	--blocklist-file '.*/std.*\.h' \
	--blocklist-file '.*/cuviddec\.h' \
	--blocklist-type wchar_t \
	--must-use-type CUresult \
	"${common[@]}" \
	--output nvcuvid.rs ../headers/nvcuvid.h -- -I "$tmp/include"

bindgen \
	--allowlist-type 'NVENC.*' \
	--allowlist-type 'NV_ENC.*' \
	--allowlist-type 'NV_ENCODE.*' \
	--allowlist-type GUID \
	--allowlist-type 'PENV.*' \
	--allowlist-function 'NvEncodeAPI.*' \
	--allowlist-function 'NvEnc.*' \
	--allowlist-var 'NVENC.*' \
	--allowlist-var 'NV_ENC.*' \
	--allowlist-var 'NV_MAX.*' \
	--blocklist-item 'NV_ENC_\w+_GUID' \
	--blocklist-file '.*/cuda\.h' \
	--blocklist-file '.*/std.*\.h' \
	--blocklist-file '.*/cuviddec\.h' \
	--must-use-type NVENCSTATUS \
	"${common[@]}" \
	--output nvEncodeAPI.rs ../headers/nvEncodeAPI.h

# The preludes that make the bindings compile.
sed -i '1i use cudarc::driver::sys::*;' cuviddec.rs
sed -i '1i use super::cuviddec::*;\nuse cudarc::driver::sys::*;\ntype wchar_t = i32;' nvcuvid.rs
sed -i '1i pub use super::super::version::*;\npub use super::super::guid::*;' nvEncodeAPI.rs
# Layout tests hold only where the Linux offsets do (`c_ulong` is 32-bit on Windows).
sed -i 's/^#\[test\]$/#[cfg(target_os = "linux")]\n#[test]/' cuviddec.rs nvcuvid.rs nvEncodeAPI.rs
# Rust 2024 requires the ABI contract to be explicit.
sed -i 's/^extern "C" {$/unsafe extern "C" {/' cuviddec.rs nvcuvid.rs nvEncodeAPI.rs
