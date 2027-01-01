#!/usr/bin/env bash
set -euo pipefail
output=${1:-mock.mp4}
# A quiet tone and a moving timer make timing and audio easy to verify.
ffmpeg -hide_banner -loglevel error -y -f lavfi -i 'testsrc2=size=640x360:rate=15' -f lavfi -i 'sine=frequency=440:sample_rate=48000' -t 60 -c:v libx264 -pix_fmt yuv420p -preset veryfast -c:a aac -b:a 96k -movflags +faststart "$output"
printf 'Created %s\n' "$output"
