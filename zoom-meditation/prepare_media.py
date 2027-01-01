#!/usr/bin/env python3
"""Normalize a recording to a predictable H.264/AAC file for Zoom playback."""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def probe(path):
    proc = subprocess.run(['ffprobe', '-v', 'error', '-show_entries', 'stream=codec_type:format=duration', '-of', 'json', str(path)], capture_output=True, text=True)
    if proc.returncode:
        raise RuntimeError('ffprobe could not read input: ' + proc.stderr.strip())
    try:
        data = json.loads(proc.stdout)
        kinds = {stream['codec_type'] for stream in data.get('streams', [])}
        duration = float(data['format']['duration'])
    except (ValueError, TypeError, KeyError) as exc:
        raise RuntimeError('input has no usable duration or streams') from exc
    if not {'video', 'audio'} <= kinds or not 0 < duration < 86400:
        raise RuntimeError('input requires audio and video and a duration under 24 hours')
    return duration


def normalize(source, destination):
    source, destination = Path(source).resolve(), Path(destination).resolve()
    if source == destination:
        raise ValueError('input and output must be different files')
    if destination.exists():
        raise FileExistsError('output exists; choose a new filename')
    if not source.is_file():
        raise FileNotFoundError('input recording does not exist')
    for command in ('ffmpeg', 'ffprobe'):
        if not shutil.which(command): raise RuntimeError(f'{command} is required')
    expected = probe(source)
    destination.parent.mkdir(parents=True, exist_ok=True)
    fd, temp = tempfile.mkstemp(prefix='.meditation-', suffix='.mp4', dir=destination.parent)
    os.close(fd)
    try:
        cmd = ['ffmpeg', '-hide_banner', '-loglevel', 'error', '-nostdin', '-y', '-i', str(source),
               '-map', '0:v:0', '-map', '0:a:0', '-vf',
               'scale=640:360:force_original_aspect_ratio=decrease,pad=640:360:(ow-iw)/2:(oh-ih)/2,fps=15',
               '-c:v', 'libx264', '-preset', 'veryfast', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-ar', '48000', '-ac', '1',
               '-b:a', '128k', '-movflags', '+faststart', '-shortest', temp]
        subprocess.run(cmd, check=True)
        actual = probe(temp)
        if abs(actual - expected) > max(2, expected * .02):
            raise RuntimeError(f'output duration {actual:.1f}s differs from input {expected:.1f}s')
        # Atomic, no-overwrite publication: destination must be on the same filesystem as temp.
        os.link(temp, destination)
        return actual
    finally:
        if os.path.exists(temp): os.unlink(temp)


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('source'); p.add_argument('destination')
    args=p.parse_args()
    try:
        duration=normalize(args.source,args.destination)
        print(f'Prepared {args.destination} ({duration:.1f} seconds)')
    except (RuntimeError, ValueError, OSError, subprocess.CalledProcessError) as exc:
        print(f'ERROR: {exc}',file=sys.stderr)
        return 1
    return 0

if __name__ == '__main__': sys.exit(main())
