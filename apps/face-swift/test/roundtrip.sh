#!/bin/bash
# Round trip without a mic or speakers:
#   synthesized speech (macOS `say`) → entity-face → you.said → stub mind → mind.said → entity-face → WAV
# then the WAV is transcribed back with the face's own STT and checked.
# Usage: test/roundtrip.sh [extra entity-face flags]      (FACE=path/to/entity-face to override)
set -euo pipefail
cd "$(dirname "$0")/.."
FACE="${FACE:-$HOME/.cache/entity-face-swift/build/release/entity-face}"
D=testdata; mkdir -p "$D"
f="--data-format=LEI16@16000"
[ -f $D/short.wav ] || say -v Samantha $f -o $D/short.wav "What time is it?"
[ -f $D/medium.wav ] || say -v Samantha $f -o $D/medium.wav "Can you move the photos from last summer into the shared album?"
[ -f $D/long.wav ] || say -v Samantha $f -o $D/long.wav "Remind me tomorrow morning to call the plumber, and also check whether the backup on the desk machine finished last night."
[ -f $D/stop.wav ] || say -v Samantha $f -o $D/stop.wav "Wait, stop. Actually, never mind."

OUT=$D/roundtrip-out.wav
TO_FACE=$D/.to-face; rm -f $TO_FACE; mkfifo $TO_FACE
# stub mind: answer each you.said with a mind.said after 300 ms (a real mind takes seconds)
stub_mind() {
  exec 3>$TO_FACE
  while IFS= read -r line; do
    text=$(printf '%s' "$line" | python3 -c 'import json,sys; e=json.load(sys.stdin); print(e["body"]["text"]) if e.get("kind")=="you.said" else None')
    [ -n "$text" ] || continue
    echo "stub mind: got you.said: $text" >&2
    sleep 0.3
    python3 -c 'import json,sys; print(json.dumps({"id":"01JD0000000000000000000000","time":"2026-11-29T00:00:00Z","node":"t","source":"mind","kind":"mind.said","body":{"text":"Okay. I heard: "+sys.argv[1]}}))' "$text" >&3
  done
  exec 3>&-
}
"$FACE" --test-wav $D/short.wav --test-wav $D/medium.wav --gap 6 --out-wav $OUT --ack-after 0 --metrics "$@" <$TO_FACE 2>$D/roundtrip.log | stub_mind
rm -f $TO_FACE
grep -v '^face: tts\|^ \|^{\|^}' $D/roundtrip.log || true
sed -n '/^{/,/^}/p' $D/roundtrip.log | python3 -c 'import json,sys; m=json.load(sys.stdin); [print(f"  {k}: {m[k]}") for k in ("end_of_speech_to_text_ms","stt_compute_ms","tts_first_audio_ms","smart_turn_ms_median","peak_footprint_mb")]'
back=$("$FACE" --transcribe $OUT 2>/dev/null)
echo "spoken audio says: $back"
for w in "what time is it" "move the photos"; do
  echo "$back" | tr 'A-Z' 'a-z' | grep -q "$w" || { echo "FAIL: '$w' not in the spoken reply"; exit 1; }
done
echo PASS round trip

# barge-in: the face is talking when the user starts; speech must stop
"$FACE" --say-first "Here is a long answer about your photos from last summer, which I sorted by place and by day, and there are many of them." \
  --test-wav $D/short.wav --out-wav $D/barge-out.wav --ack-after 0 --no-talker --metrics </dev/null 2>$D/barge.log >/dev/null
ms=$(sed -n '/^{/,/^}/p' $D/barge.log | python3 -c 'import json,sys; print(json.load(sys.stdin)["barge_in_ms"])')
echo "  barge_in_ms: $ms"
[ "$ms" != "[]" ] || { echo "FAIL: no barge-in"; exit 1; }

# hush: {"hush":true} on stdin stops speech mid-sentence
python3 -c 'import wave;w=wave.open("'$D'/silence.wav","wb");w.setnchannels(1);w.setsampwidth(2);w.setframerate(16000);w.writeframes(bytes(32000))'
(sleep 1; echo '{"say":"Here is a long answer about your photos from last summer, which I sorted by place and by day."}'; sleep 1.5; echo '{"hush":true}'; sleep 6) | \
  "$FACE" --test-wav $D/silence.wav --gap 6 --out-wav $D/hush-out.wav --ack-after 0 --no-talker --metrics 2>$D/hush.log >/dev/null
ms=$(sed -n '/^{/,/^}/p' $D/hush.log | python3 -c 'import json,sys; print(json.load(sys.stdin)["hush_ms"])')
dur=$(afinfo $D/hush-out.wav | awk '/estimated duration/ {print $3}')
echo "  hush_ms: $ms  (spoken before hush: ${dur}s)"
python3 -c "import sys; sys.exit(0 if float('$dur') < 2.0 else 1)" || { echo "FAIL: hush did not stop speech"; exit 1; }
echo PASS barge-in + hush
