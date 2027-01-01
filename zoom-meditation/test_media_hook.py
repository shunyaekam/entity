#!/usr/bin/env python3
"""Exercise Chromium's injected source without connecting to Zoom."""
import argparse
import asyncio
import json
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from functools import partial
from pathlib import Path
from threading import Thread
from meditation import MEDIA_HOOK

async def test(path):
    from playwright.async_api import async_playwright
    handler = partial(SimpleHTTPRequestHandler, directory=str(path.parent))
    server = ThreadingHTTPServer(('127.0.0.1', 0), handler)
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        async with async_playwright() as p:
            browser = await p.chromium.launch(headless=False, args=['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'])
            context = await browser.new_context(permissions=['microphone', 'camera'])
            url = f'http://127.0.0.1:{server.server_port}/{path.name}'
            await context.add_init_script(script=f'({MEDIA_HOOK})({json.dumps({"mediaUrl": url})});')
            page = await context.new_page()
            await page.goto(f'http://127.0.0.1:{server.server_port}/')
            tracks = await page.evaluate('''async () => {
                let s = await navigator.mediaDevices.getUserMedia({audio:true, video:true});
                window.__stream = s;
                return s.getTracks().map(t => t.kind);
            }''')
            if sorted(tracks) != ['audio', 'video']: raise RuntimeError(f'Unexpected tracks {tracks}')
            await page.evaluate('window.__meditationVideo.play()')
            await page.wait_for_timeout(2500)
            clock = await page.evaluate('window.__meditationVideo.currentTime')
            if clock < 1: raise RuntimeError(f'Playback did not advance: {clock}')
            print(f'PASS: audio and video tracks created, playback advanced to {clock:.2f}s')
            await browser.close()
    finally:
        server.shutdown(); server.server_close()

if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('video', type=Path)
    args = parser.parse_args()
    asyncio.run(test(args.video.resolve()))
