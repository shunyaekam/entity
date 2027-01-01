#!/usr/bin/env python3
"""Inspect a meditation recording before configuring its Zoom session."""
import argparse
import json
import math
import shutil
import subprocess
import sys
from pathlib import Path


def inspect(path: Path, lead_minutes: float, discussion_minutes: float, basic: bool) -> int:
    if not path.is_file():
        print(f"ERROR: recording is not a readable file: {path}", file=sys.stderr)
        return 2
    if not shutil.which("ffprobe"):
        print("ERROR: ffprobe is required (install ffmpeg).", file=sys.stderr)
        return 2
    result = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration:stream=codec_type,codec_name,width,height", "-of", "json", str(path)],
        capture_output=True, text=True, check=False,
    )
    if result.returncode:
        print("ERROR: ffprobe could not read the recording: " + result.stderr.strip(), file=sys.stderr)
        return 2
    try:
        data = json.loads(result.stdout)
        duration = float(data["format"]["duration"])
        if not math.isfinite(duration) or duration <= 0:
            raise ValueError("duration must be positive and finite")
    except (ValueError, KeyError, TypeError, json.JSONDecodeError) as exc:
        print(f"ERROR: cannot determine duration: {exc}", file=sys.stderr)
        return 2
    streams = data.get("streams", [])
    video = next((s for s in streams if s.get("codec_type") == "video"), None)
    audio = next((s for s in streams if s.get("codec_type") == "audio"), None)
    if not video or not audio:
        print("ERROR: recording must contain both a video stream and an audio stream.", file=sys.stderr)
        return 2
    print(f"Recording: {path}")
    print(f"Duration: {duration / 60:.2f} minutes")
    print(f"Video: {video.get('codec_name', 'unknown')} {video.get('width', '?')}x{video.get('height', '?')}")
    print(f"Audio: {audio.get('codec_name', 'unknown')}")
    total = lead_minutes + duration / 60 + discussion_minutes
    print(f"Planned meeting occupancy: {total:.2f} minutes, including lead and discussion")
    if basic and total >= 40:
        print("ERROR: plan reaches or exceeds Zoom Basic's usual 40-minute limit; allow extra margin for joining and delays.", file=sys.stderr)
        return 1
    if basic and total > 35:
        print("WARNING: less than five minutes of margin remain under the usual 40-minute Basic limit.", file=sys.stderr)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recording", type=Path)
    parser.add_argument("--lead-minutes", type=float, default=3, help="minutes in meeting before playback (default: 3)")
    parser.add_argument("--discussion-minutes", type=float, default=0)
    parser.add_argument("--basic", action="store_true", help="check Zoom Basic's usual 40-minute limit")
    args = parser.parse_args()
    if not all(math.isfinite(x) and x >= 0 for x in (args.lead_minutes, args.discussion_minutes)):
        parser.error("lead and discussion must be finite nonnegative minutes")
    return inspect(args.recording, args.lead_minutes, args.discussion_minutes, args.basic)


if __name__ == "__main__":
    sys.exit(main())
