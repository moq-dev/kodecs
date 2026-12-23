#!/usr/bin/env bash
# Regenerates videodev2.rs from Linux 6.12 UAPI headers, given their include
# directory: nixpkgs builds them as `pkgs.makeLinuxHeaders { inherit
# (pkgs.linuxKernel.kernels.linux_6_12) src version; }`. Needs bindgen-cli
# 0.72.1 and rustfmt on the PATH. Integer types are fixed-width, so the
# definitions serve every Linux target; the layout assertions hold x86_64's,
# where the merge queue tests, and compile only there.
set -euo pipefail
cd "$(dirname "$0")"
include=${1:?pass the kernel UAPI include directory holding linux/videodev2.h}

# What the crate names. Bindgen adds the types these hold, and an enum brings
# all its values.
types=(
    # Structs
    v4l2_buffer v4l2_capability v4l2_control v4l2_decoder_cmd v4l2_encoder_cmd v4l2_event
    v4l2_event_subscription v4l2_fmtdesc v4l2_format v4l2_frmivalenum v4l2_frmsizeenum v4l2_queryctrl
    v4l2_requestbuffers v4l2_selection v4l2_streamparm
    # Enums
    v4l2_buf_type v4l2_colorspace v4l2_field v4l2_frmivaltypes v4l2_frmsizetypes v4l2_memory
    v4l2_mpeg_video_bitrate_mode v4l2_mpeg_video_frame_skip_mode v4l2_mpeg_video_h264_level
    v4l2_mpeg_video_h264_profile v4l2_mpeg_video_header_mode v4l2_quantization v4l2_xfer_func
    v4l2_ycbcr_encoding
)
vars=(
    V4L2_CAP_STREAMING V4L2_CAP_VIDEO_CAPTURE_MPLANE V4L2_CAP_VIDEO_M2M V4L2_CAP_VIDEO_M2M_MPLANE
    V4L2_CID_MIN_BUFFERS_FOR_CAPTURE V4L2_CID_MPEG_MFC51_VIDEO_FRAME_SKIP_MODE
    V4L2_CID_MPEG_VIDEO_BITRATE V4L2_CID_MPEG_VIDEO_BITRATE_MODE V4L2_CID_MPEG_VIDEO_FORCE_KEY_FRAME
    V4L2_CID_MPEG_VIDEO_FRAME_SKIP_MODE V4L2_CID_MPEG_VIDEO_GOP_SIZE V4L2_CID_MPEG_VIDEO_H264_LEVEL
    V4L2_CID_MPEG_VIDEO_H264_MAX_QP V4L2_CID_MPEG_VIDEO_H264_MIN_QP V4L2_CID_MPEG_VIDEO_H264_PROFILE
    V4L2_CID_MPEG_VIDEO_HEADER_MODE V4L2_CID_MPEG_VIDEO_PREPEND_SPSPPS_TO_IDR
    V4L2_CID_MPEG_VIDEO_REPEAT_SEQ_HEADER V4L2_CTRL_FLAG_DISABLED V4L2_DEC_CMD_START V4L2_DEC_CMD_STOP
    V4L2_ENC_CMD_START V4L2_ENC_CMD_STOP V4L2_EVENT_EOS V4L2_EVENT_SOURCE_CHANGE V4L2_FWHT_FL_I_FRAME
    V4L2_SEL_TGT_COMPOSE V4L2_SEL_TGT_CROP
)
join() { local IFS='|'; echo "$*"; }

echo '#include <linux/videodev2.h>' >wrapper.h
trap 'rm -f wrapper.h' EXIT
bindgen wrapper.h \
    --no-doc-comments \
    --allowlist-type "$(join "${types[@]}")" \
    --allowlist-var "$(join "${vars[@]}")" \
    --blocklist-type '(timeval|timespec|__time_t|__suseconds_t|__syscall_slong_t)' \
    --raw-line 'pub use libc::{timespec, timeval};' \
    -o videodev2.rs \
    -- -I"$include"
# Gate the layout assertions to x86_64 Linux in place of bindgen's outer allow, which the
# workspace lints reject; mod.rs allows those clippy lints.
sed -i 's/^#\[allow(clippy::unnecessary_operation, clippy::identity_op)\]$/#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]/' videodev2.rs
rustfmt --edition 2024 videodev2.rs
