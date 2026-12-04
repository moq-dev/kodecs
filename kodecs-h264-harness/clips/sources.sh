#!/usr/bin/env bash
# Builds a raw source the clips encode, as a directory holding <source>-1080p.y4m and
# <source>-720p.y4m (60 frames each, 8-bit 4:2:0, BT.709 limited range) and a README naming its
# license, ready for upload.sh. Run in the flake's .#clips shell.
#
#   sources.sh camera TIFF_DIR OUT_DIR  Tears of Steel's 4K TIFFs 6500 to 6559, from
#                                       https://media.xiph.org/tearsofsteel/tearsofsteel-4k-tiff/
#   sources.sh screen OUT_DIR           a screen capture of an editor recorded here, on a virtual
#                                       display (Linux)
#   sources.sh slides OUT_DIR           a screen capture of slides drawn and presented here, on a
#                                       virtual display (Linux)
set -euo pipefail

usage='usage: sources.sh camera TIFF_DIR OUT_DIR | sources.sh screen|slides OUT_DIR'
source=${1:?$usage}
frames=60
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# Downscales, as a live encoder's capture pipeline does for a 720p stream, and converts to 4:2:0.
scale() {
	local input=$1 crop=$2 out=$3 name=$4
	shift 4
	for size in 1920x1080 1280x720; do
		ffmpeg -nostdin -loglevel error "$@" -i "$input" -frames:v "$frames" \
			-vf "${crop}scale=${size/x/:}:flags=lanczos+accurate_rnd+full_chroma_int:out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1" \
			-color_range tv -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
			-f yuv4mpegpipe "$out/$name-${size#*x}p.y4m"
	done
}

# Starts a 1920x1080 virtual display and exports DISPLAY. Xvfb picks a free display and writes its
# number once it serves it, so nothing here can reach another X session.
start_display() {
	Xvfb -displayfd 3 -screen 0 1920x1080x24 -nolisten tcp 3> "$tmp/display" &
	xvfb=$!
	trap 'kill "$xvfb" 2> /dev/null; rm -rf "$tmp"' EXIT
	until [[ -s $tmp/display ]]; do
		if ! kill -0 "$xvfb" 2> /dev/null; then
			echo "Xvfb exited before serving a display" >&2
			exit 1
		fi
		sleep 0.1
	done
	DISPLAY=:$(< "$tmp/display")
	export DISPLAY
	# Without a window manager, keyboard focus follows the pointer.
	xdotool mousemove 960 540
}

# Records the display's next $frames frames at 30 fps to $tmp/capture.mkv, in the background.
start_capture() {
	ffmpeg -nostdin -loglevel error -f x11grab -draw_mouse 0 -framerate 30 -video_size 1920x1080 -i "$DISPLAY" \
		-frames:v "$frames" -c:v ffv1 "$tmp/capture.mkv" &
	capture=$!
	sleep 0.2
}

case $source in
camera)
	tiffs=${2:?$usage}
	out=${3:?$usage}
	mkdir -p "$out"
	# One handheld shot following a man across an Amsterdam bridge, with no visual effects.
	# The 4096x1714 frames are cropped to their centered 16:9 window rather than letterboxed,
	# as a camera fills the frame.
	scale "$tiffs/graded_edit_%05d.tif" crop=3040:1710, "$out" camera -framerate 24 -start_number 6500
	cat > "$out/README.md" <<-'EOF'
		# camera

		Frames 6500 to 6559 of the short film "Tears of Steel", cropped from its 4K TIFF frames
		(https://media.xiph.org/tearsofsteel/tearsofsteel-4k-tiff/) to 16:9 and scaled to 1080p and
		720p, by kodecs-h264-harness/clips/sources.sh in https://github.com/moq-dev/kodecs.

		(CC) Blender Foundation | mango.blender.org

		Licensed under the Creative Commons Attribution 3.0 license:
		https://creativecommons.org/licenses/by/3.0/
	EOF
	;;
screen)
	out=${2:?$usage}
	mkdir -p "$out"
	# The editor shows this file, which the repository licenses as MIT OR Apache-2.0.
	file=$(cd "$(dirname "$0")/.." && pwd)/src/conformance.rs
	start_display
	TERM=xterm-256color xterm -geometry 240x70+0+0 -fa 'DejaVu Sans Mono' -fs 13 -bg '#1c1c1c' -fg '#d0d0d0' \
		-e vim -u NONE -N -c 'syntax on' -c 'colorscheme habamax' -c 'set number autoindent tabstop=4' -c 'normal! 100Gzt' "$file" &
	until xdotool search --class xterm > /dev/null 2>&1; do sleep 0.1; done
	sleep 1
	# Typing a comment, then scrolling a line at a time, as a screen share of a code review shows.
	start_capture
	xdotool key o type --delay 25 '// Every row is compared before the next.'
	xdotool key Escape
	for _ in $(seq 40); do
		xdotool key ctrl+e
		sleep 0.03
	done
	wait "$capture"
	scale "$tmp/capture.mkv" "" "$out" screen
	cat > "$out/README.md" <<-'EOF'
		# screen

		A screen capture of vim editing kodecs-h264-harness's source, recorded for these clips on a
		1920x1080 virtual display and scaled to 1080p and 720p, by
		kodecs-h264-harness/clips/sources.sh in https://github.com/moq-dev/kodecs.

		Dedicated to the public domain under CC0 1.0:
		https://creativecommons.org/publicdomain/zero/1.0/
	EOF
	;;
slides)
	out=${2:?$usage}
	mkdir -p "$out"
	# Three slides, each cut to as a presenter advances: a title on a gradient, bullets, and a bar
	# chart, drawn here by FFmpeg in DejaVu Sans.
	printf '%s' 'Live video, frame by frame' > "$tmp/title.txt"
	printf '%s' 'What a low-latency encoder spends its bits on' > "$tmp/subtitle.txt"
	printf '%s' 'Where the bits go' > "$tmp/heading.txt"
	printf '%s
' '- Keyframes: a whole picture at once' '- Motion: blocks copied from the last frame' \
		'- Text: sharp edges that blur at low rates' '- Slide changes: every block new' > "$tmp/bullets.txt"
	printf '%s' 'Bits per frame (kbit)' > "$tmp/chart.txt"
	draw="font=DejaVu Sans:fontcolor"
	ffmpeg -nostdin -loglevel error -f lavfi \
		-i "gradients=s=1920x1080:c0=0x1d3557:c1=0x457b9d:x0=0:y0=0:x1=1920:y1=1080:nb_colors=2:speed=0" \
		-vf "drawtext=$draw=white:fontsize=110:textfile=$tmp/title.txt:x=(w-tw)/2:y=400,drawtext=$draw=0xd8e2ef:fontsize=52:textfile=$tmp/subtitle.txt:x=(w-tw)/2:y=580" \
		-frames:v 1 "$tmp/1.png"
	ffmpeg -nostdin -loglevel error -f lavfi -i "color=c=0xf8f9fa:s=1920x1080" \
		-vf "drawbox=x=0:y=0:w=iw:h=170:color=0x1d3557:t=fill,drawtext=$draw=white:fontsize=80:textfile=$tmp/heading.txt:x=120:y=45,drawtext=$draw=0x212529:fontsize=60:line_spacing=50:textfile=$tmp/bullets.txt:x=160:y=300" \
		-frames:v 1 "$tmp/2.png"
	bars=
	for bar in 0:820 1:260 2:380 3:640; do
		bars+="drawbox=x=$((300 + ${bar%%:*} * 360)):y=$((950 - ${bar#*:})):w=240:h=${bar#*:}:color=0xe63946:t=fill,"
	done
	ffmpeg -nostdin -loglevel error -f lavfi -i "color=c=white:s=1920x1080" \
		-vf "${bars}drawbox=x=240:y=950:w=1440:h=6:color=0x212529:t=fill,drawtext=$draw=0x212529:fontsize=70:textfile=$tmp/chart.txt:x=(w-tw)/2:y=40" \
		-frames:v 1 "$tmp/3.png"
	start_display
	feh --fullscreen --hide-pointer "$tmp/1.png" "$tmp/2.png" "$tmp/3.png" &
	until xdotool search --class feh > /dev/null 2>&1; do sleep 0.1; done
	sleep 1
	start_capture
	sleep 0.5
	xdotool key Right
	sleep 0.7
	xdotool key Right
	wait "$capture"
	scale "$tmp/capture.mkv" "" "$out" slides
	cat > "$out/README.md" <<-'EOF'
		# slides

		A screen capture of three slides, drawn and presented for these clips on a 1920x1080 virtual
		display and scaled to 1080p and 720p, by kodecs-h264-harness/clips/sources.sh in
		https://github.com/moq-dev/kodecs.

		Dedicated to the public domain under CC0 1.0:
		https://creativecommons.org/publicdomain/zero/1.0/
	EOF
	;;
*)
	echo "unknown source $source: camera, screen, or slides" >&2
	exit 1
	;;
esac
