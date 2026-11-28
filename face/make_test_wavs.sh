#!/bin/sh
# Generate test speech with macOS `say` (no mic needed). Output: testdata/*.wav (git-ignored).
set -e
cd "$(dirname "$0")"
mkdir -p testdata
v="${VOICE:-Samantha}"
f="--data-format=LEI16@16000"
say -v "$v" $f -o testdata/short.wav "What time is it?"
say -v "$v" $f -o testdata/medium.wav "Can you move the photos from last summer into the shared album?"
say -v "$v" $f -o testdata/long.wav "Remind me tomorrow morning to call the plumber, and also check whether the backup on the desk machine finished last night."
say -v "$v" $f -o testdata/stop.wav "Wait, stop. Actually, never mind."
ls -l testdata
