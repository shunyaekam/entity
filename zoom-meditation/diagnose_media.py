import asyncio, json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from playwright.async_api import async_playwright
from meditation import MEDIA_HOOK, read_config

class Handler(SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header('Access-Control-Allow-Origin','*')
        super().end_headers()
    def log_message(self,*args): pass
async def main():
    c=read_config('/etc/zoom-meditation/config.json')
    s=ThreadingHTTPServer(('127.0.0.1',0),partial(Handler,directory='/opt/zoom-meditation'))
    Thread(target=s.serve_forever,daemon=True).start()
    try:
      async with async_playwright() as p:
        b=await p.chromium.launch(headless=False,args=['--use-fake-ui-for-media-stream','--use-fake-device-for-media-stream','--autoplay-policy=no-user-gesture-required'])
        ctx=await b.new_context(permissions=['camera','microphone'])
        await ctx.route('https://app.zoom.us/__meditation_recording.mp4', lambda route: route.fulfill(path='/opt/zoom-meditation/mock.mp4', content_type='video/mp4'))
        await ctx.add_init_script(script=f'({MEDIA_HOOK})({json.dumps({"mediaUrl":"https://app.zoom.us/__meditation_recording.mp4"})});')
        pg=await ctx.new_page()
        await pg.goto('https://app.zoom.us/wc/join/'+c['meeting_number'],wait_until='domcontentloaded',timeout=45000)
        await pg.wait_for_timeout(5000)
        print('TITLE',await pg.title())
        result=await pg.evaluate('''async () => { try {let s=await navigator.mediaDevices.getUserMedia({audio:true,video:true}); return {tracks:s.getTracks().map(x=>x.kind), ready:window.__meditationVideo.readyState};} catch(e) {return {error:String(e), mediaError:window.__meditationVideo?.error?.message};} }''')
        print(result)
        await b.close()
    finally: s.shutdown(); s.server_close()
asyncio.run(main())
