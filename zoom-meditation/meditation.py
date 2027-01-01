#!/usr/bin/env python3
"""Experimental browser-based Zoom playback. Real meeting validation is mandatory."""
import argparse
import asyncio
import json
import logging
import re
import sys
from datetime import datetime
from pathlib import Path
from zoneinfo import ZoneInfo

LOG = logging.getLogger('meditation')

# One shared HTML media element supplies both tracks, keeping playback on one clock.
# Zoom may change its web client or device acquisition behavior; verify in a real meeting.
MEDIA_HOOK = r"""({mediaUrl}) => {
  const original = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  const video = document.createElement('video');
  video.src = mediaUrl; video.preload = 'auto'; video.playsInline = true;
  video.crossOrigin = 'anonymous'; video.volume = 1;
  window.__meditationVideo = video;
  let streamPromise;
  async function stream() {
    if (!streamPromise) streamPromise = (async () => {
      if (video.readyState < 1) await new Promise((resolve, reject) => {
        video.addEventListener('loadedmetadata', resolve, {once: true});
        video.addEventListener('error', () => reject(new Error('Recording failed to load')), {once: true});
        video.load();
      });
      const s = video.captureStream();
      if (!s.getVideoTracks().length || !s.getAudioTracks().length)
        throw new Error('Recording must provide both audio and video tracks');
      return s;
    })();
    return streamPromise;
  }
  navigator.mediaDevices.getUserMedia = async constraints => {
    if (!constraints || (!constraints.audio && !constraints.video)) return original(constraints);
    const src = await stream();
    const tracks = [];
    if (constraints.audio) tracks.push(...src.getAudioTracks().map(t => t.clone()));
    if (constraints.video) tracks.push(...src.getVideoTracks().map(t => t.clone()));
    return new MediaStream(tracks);
  };
}"""


def read_config(path):
    data = json.loads(Path(path).read_text())
    required = ('meeting_number', 'meeting_passcode', 'display_name', 'recording', 'timezone', 'playback_time')
    if any(not data.get(k) for k in required):
        raise ValueError('Missing a required configuration value')
    if not re.fullmatch(r'\d{9,12}', str(data['meeting_number'])):
        raise ValueError('meeting_number must contain 9–12 digits')
    if data['meeting_passcode'] == 'replace-me':
        raise ValueError('Set the meeting passcode')
    ZoneInfo(data['timezone'])
    datetime.strptime(data['playback_time'], '%H:%M')
    if not Path(data['recording']).is_file():
        raise ValueError('Recording file does not exist')
    for key, default in [('join_timeout_seconds', 120), ('max_start_lateness_seconds', 10), ('discussion_seconds', 300)]:
        value = data.get(key, default)
        if isinstance(value, bool) or not isinstance(value, (int, float)) or not 0 <= value <= 86400:
            raise ValueError(f'Invalid {key}')
        data[key] = value
    return data


def target_time(config, now=None):
    tz = ZoneInfo(config['timezone'])
    now = now or datetime.now(tz)
    hour, minute = map(int, config['playback_time'].split(':'))
    return now.astimezone(tz).replace(hour=hour, minute=minute, second=0, microsecond=0)


async def click_first(page, patterns, timeout=3000):
    for pattern in patterns:
        loc = page.get_by_role('button', name=re.compile(pattern, re.I)).first
        try:
            if await loc.is_visible(timeout=timeout):
                await loc.click(timeout=timeout)
                return True
        except Exception:
            pass
    return False


async def run(config, immediate=False):
    from playwright.async_api import async_playwright
    start = datetime.now(ZoneInfo(config['timezone'])) if immediate else target_time(config)
    now = datetime.now(start.tzinfo)
    if not immediate and (now.weekday() >= 5 or (now - start).total_seconds() > config['max_start_lateness_seconds']):
        raise RuntimeError('Outside the permitted weekday start window; refusing late playback')
    # Bind locally to avoid exposing the recording or meeting credentials over the network.
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from threading import Thread
    recording = Path(config['recording']).resolve()
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != '/recording.mp4':
                self.send_error(404); return
            self.send_response(200)
            self.send_header('Content-Type', 'video/mp4')
            self.send_header('Content-Length', str(recording.stat().st_size))
            self.send_header('Access-Control-Allow-Origin', '*')
            self.end_headers()
            try:
                with recording.open('rb') as f:
                    while block := f.read(1024 * 1024): self.wfile.write(block)
            except (BrokenPipeError, ConnectionResetError): pass
        def log_message(self, *args): pass
    server = HTTPServer(('127.0.0.1', 0), Handler)
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        async with async_playwright() as p:
            browser = await p.chromium.launch(headless=config.get('headless', False), args=['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', '--autoplay-policy=no-user-gesture-required'])
            context = await browser.new_context(permissions=['camera', 'microphone'])
            # Serve the media as a same-origin intercepted request. Zoom's CSP blocks localhost media.
            media_url = 'https://app.zoom.us/__meditation_recording.mp4'
            await context.route(media_url, lambda route: route.fulfill(path=str(recording), content_type='video/mp4'))
            hook = f"({MEDIA_HOOK})({json.dumps({'mediaUrl': media_url})});"
            await context.add_init_script(script=hook)
            page = await context.new_page()
            url = 'https://app.zoom.us/wc/join/' + str(config['meeting_number'])
            LOG.info('Opening Zoom web meeting')
            await page.goto(url, wait_until='domcontentloaded', timeout=60000)
            name = page.locator('input[placeholder*="name" i], input[aria-label*="name" i], input#inputname, input#input-for-name').first
            await name.wait_for(state='visible', timeout=int(config['join_timeout_seconds'] * 1000))
            await name.fill(config['display_name'])
            password = page.locator('input#input-for-pwd, input[type="password"], input[id*="passcode" i], input[placeholder*="passcode" i]').first
            password_submitted = await password.is_visible()
            if password_submitted: await password.fill(str(config['meeting_passcode']))
            if not await click_first(page, [r'^join$', r'^join meeting$']):
                raise RuntimeError('Could not find Zoom Join button; web UI may have changed')
            LOG.info('Join requested; waiting for the meeting')
            leave = page.get_by_role('button', name=re.compile(r'^leave( meeting)?$', re.I)).first
            deadline = asyncio.get_running_loop().time() + config['join_timeout_seconds']
            while asyncio.get_running_loop().time() < deadline:
                if await leave.is_visible(): break
                if await page.get_by_text(re.compile(r"automated bots.*not allowed|automated bots.*aren.t allowed", re.I)).count():
                    raise RuntimeError('Zoom blocked automated browser entry; Meeting SDK authorization is required')
                if await password.is_visible() and not password_submitted:
                    LOG.info('Submitting meeting passcode')
                    await password.fill(str(config['meeting_passcode']))
                    if not await click_first(page, [r'^join$', r'^join meeting$']):
                        raise RuntimeError('Could not submit the meeting passcode')
                    password_submitted = True
                await asyncio.sleep(1)
            else:
                raise RuntimeError('Meeting entry timed out; check passcode, waiting room and join-before-host settings')
            await click_first(page, [r'join (audio|with computer audio)', r'computer audio'], timeout=1000)
            await click_first(page, [r'^start video$', r'^start my video$'], timeout=1000)
            await click_first(page, [r'^unmute$', r'^unmute my audio$'], timeout=1000)
            # Confirm the controls now offer the inverse actions; never claim an unverified broadcast.
            mute = page.get_by_role('button', name=re.compile(r'^mute( my audio)?$', re.I)).first
            stop_video = page.get_by_role('button', name=re.compile(r'^stop (my )?video$', re.I)).first
            if not (await mute.is_visible() and await stop_video.is_visible()):
                raise RuntimeError('Could not confirm microphone and camera are enabled')
            if immediate:
                start = datetime.now(start.tzinfo)
            seconds = (start - datetime.now(start.tzinfo)).total_seconds()
            if seconds < -config['max_start_lateness_seconds']:
                raise RuntimeError('Meeting joined too late; refusing late playback')
            if seconds > 0:
                LOG.info('Joined; waiting for scheduled playback')
                await asyncio.sleep(seconds)
            # The hook may be in the meeting frame. Select only frames that acquired media.
            frames = []
            for frame in page.frames:
                try:
                    if await frame.evaluate("!!window.__meditationVideo && window.__meditationVideo.readyState >= 1"):
                        frames.append(frame)
                except Exception: pass
            if len(frames) != 1:
                raise RuntimeError(f'Expected one active media frame, found {len(frames)}')
            frame = frames[0]
            duration = await frame.evaluate("async () => { const v=window.__meditationVideo; await v.play(); return v.duration; }")
            if not isinstance(duration, (int, float)) or duration <= 0:
                raise RuntimeError('Recording has no valid duration')
            LOG.info('Playback started; duration %.1f seconds', duration)
            # Detect early disconnect or a stalled player instead of blindly reporting success.
            last = 0.0
            while True:
                await asyncio.sleep(5)
                if not await leave.is_visible(): raise RuntimeError('Meeting ended or disconnected during playback')
                state = await frame.evaluate("() => ({t: window.__meditationVideo.currentTime, ended: window.__meditationVideo.ended, paused: window.__meditationVideo.paused})")
                if state['ended']: break
                if state['paused'] or state['t'] <= last: raise RuntimeError('Playback stalled')
                last = state['t']
            LOG.info('Playback completed; discussion time %.0f seconds', config['discussion_seconds'])
            await click_first(page, [r'^mute$', r'^mute my audio$'], timeout=1000)
            await asyncio.sleep(config['discussion_seconds'])
            await click_first(page, [r'^leave$', r'^leave meeting$'])
            await click_first(page, [r'^leave meeting$'], timeout=1000)
            LOG.info('Departure requested')
            await browser.close()
    finally:
        server.shutdown()
        server.server_close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', required=True)
    parser.add_argument('--now', action='store_true', help='start immediately for a supervised test')
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format='%(asctime)s %(levelname)s %(message)s')
    config = None
    try:
        config = read_config(args.config)
        asyncio.run(run(config, args.now))
    except Exception as exc:
        message = str(exc).split('\n')[0]
        if config:
            for secret in (str(config['meeting_passcode']), str(config['meeting_number']), str(config.get('invite_token', ''))):
                if not secret: continue
                message = message.replace(secret, '[redacted]')
        LOG.error('Session failed: %s', message)
        return 1
    return 0

if __name__ == '__main__': sys.exit(main())
