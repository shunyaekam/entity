#!/usr/bin/env python3
"""Read-only, best-effort live Mac context collector."""
from __future__ import annotations
import datetime as dt, hashlib, html, importlib.util, json, os, re, shutil, sqlite3, stat, subprocess, sys, tempfile, time
from pathlib import Path
from urllib.parse import urlsplit
H=Path.home(); ROOT=H/'.entity'; MEDIA=ROOT/'desk_media'; DATALESS=0x40000000
ROOT.mkdir(exist_ok=True); MEDIA.mkdir(exist_ok=True)
def safe(p):
    try:
        # Refuse symlinks and check every component before opening, including directory traversal.
        p=Path(p).absolute()
        for q in [p,*p.parents]:
            s=os.lstat(q)
            if stat.S_ISLNK(s.st_mode) or getattr(s,'st_flags',0)&DATALESS: return False
        return True
    except OSError: return False
def cmd(args, timeout=5):
    try:
        r=subprocess.run(args,capture_output=True,text=True,timeout=timeout)
        return r.stdout.strip() if r.returncode==0 else ''
    except (OSError,subprocess.SubprocessError): return ''
def apple(script, timeout=5): return cmd(['/usr/bin/osascript','-e',script],timeout)
def good_url(u):
    try:
        p=urlsplit(u); host=(p.hostname or '').lower(); path=p.path.lower()
        return p.scheme in ('http','https') and bool(host) and host not in ('localhost','127.0.0.1','::1') and not re.search(r'(^|\.)(doubleclick|googleadservices|googlesyndication|analytics|tracker|facebook\.com|accounts\.google)\.',host) and not re.search(r'(^|/)(login|signin|sign-in|auth|oauth|account|accounts|redirect)(/|$)',path) and not (re.search(r'(^|\.)google\.[^/]+$',host) and path in ('/search','/url','/'))
    except Exception: return False
def chrome_tabs():
    s='''if application "Google Chrome" is running then
 tell application "Google Chrome"
 set outText to ""
 repeat with w in windows
 repeat with t in tabs of w
 set outText to outText & (title of t as text) & (ASCII character 9) & (URL of t as text) & linefeed
 end repeat
 end repeat
 return outText
 end tell
 end if'''
    return [dict(title=a[:240],url=b) for line in apple(s,8).splitlines() if '\t' in line for a,b in [line.split('\t',1)] if good_url(b)][:60]
def history():
    p=H/'Library/Application Support/Google/Chrome/Default/History'
    if not safe(p): return []
    with tempfile.TemporaryDirectory(prefix='entity-history-') as d:
        dst=Path(d)/'History'; shutil.copy2(p,dst)
        # Copy WAL only when present and materialized; the snapshot is best effort.
        for suffix in ('-wal','-shm'):
            src=Path(str(p)+suffix)
            if safe(src): shutil.copy2(src,str(dst)+suffix)
        with sqlite3.connect(f'file:{dst}?mode=ro',uri=True,timeout=2) as db:
            rows=db.execute('SELECT title,url,last_visit_time FROM urls WHERE last_visit_time>? ORDER BY last_visit_time DESC LIMIT 300',((time.time()-36*3600+11644473600)*1000000,)).fetchall()
        return [dict(title=(t or '')[:240],url=u,visited_at=round(v/1e6-11644473600)) for t,u,v in rows if good_url(u)][:50]
def pdf_info(p):
    text=''
    try:
        from pypdf import PdfReader
        reader=PdfReader(str(p)); text='\n'.join((page.extract_text() or '') for page in reader.pages[:3])[:2500]
    except Exception: pass
    if not text:
        try:
            import fitz
            with fitz.open(str(p)) as doc: text='\n'.join(page.get_text() for page in list(doc)[:3])[:2500]
        except Exception: pass
    if not text and shutil.which('pdftotext'): text=cmd(['pdftotext','-f','1','-l','3','-layout',str(p),'-'],12)[:2500]
    if not text: text=cmd(['mdls','-raw','-name','kMDItemTextContent',str(p)],5)[:2500]
    thumb=''
    if shutil.which('qlmanage'):
        with tempfile.TemporaryDirectory(prefix='entity-thumb-') as d:
            cmd(['qlmanage','-t','-s','800','-o',d,str(p)],15)
            images=list(Path(d).glob('*.png'))
            if images:
                name='pdf-'+hashlib.sha256(str(p).encode()).hexdigest()[:16]+'.png'; shutil.copy2(images[0],MEDIA/name); thumb='/desk/media/'+name
    return {'text':text if text!='(null)' else '', 'thumbnail':thumb}
def files():
    cutoff=time.time()-96*3600; found=[]
    def scan(d,depth):
        if not safe(d): return
        try:
            with os.scandir(d) as it:
                for entry in it:
                    if entry.name.startswith('.') or entry.is_symlink(): continue
                    p=Path(entry.path)
                    try:
                        s=entry.stat(follow_symlinks=False)
                        if getattr(s,'st_flags',0)&DATALESS: continue
                        if stat.S_ISDIR(s.st_mode) and depth>0: scan(p,depth-1)
                        elif stat.S_ISREG(s.st_mode) and s.st_mtime>=cutoff: found.append((s.st_mtime,p,s.st_size))
                    except OSError: continue
        except OSError: pass
    for folder,depth in ((H/'Downloads',1),(H/'Desktop',1),(H/'Documents',1)): scan(folder,depth)
    found.sort(reverse=True,key=lambda x:x[0]); out=[]; pdfs=0
    for m,p,size in found[:80]:
        item={'path':str(p),'modified_at':int(m),'size':size}
        if p.suffix.lower()=='.pdf' and pdfs<5 and safe(p):
            try: item.update(pdf_info(p)); pdfs+=1
            except Exception: pass
        out.append(item)
    return out
def apps():
    s='tell application "System Events" to return name of first application process whose frontmost is true'
    a=apple(s); b=apple('tell application "System Events" to return name of every application process whose background only is false')
    return a, [x.strip() for x in b.split(',') if x.strip()]
def notes():
    script = """var a=Application('Notes'), ns=a.notes, dates=ns.modificationDate();
var idx=dates.map((d,i)=>[d.getTime(),i]).sort((x,y)=>y[0]-x[0]).slice(0,6);
JSON.stringify(idx.map(x=>({title:ns[x[1]].name(),excerpt:ns[x[1]].plaintext().slice(0,240)})))"""
    result=cmd(['/usr/bin/osascript','-l','JavaScript','-e',script],4)
    return json.loads(result) if result else []
def messages():
    p=H/'Library/Messages/chat.db'
    if not safe(p): return []
    with sqlite3.connect(f'file:{p}?mode=ro',uri=True,timeout=2) as db:
        rows=db.execute('''SELECT c.chat_identifier, m.text, m.date FROM message m JOIN chat_message_join j ON j.message_id=m.ROWID JOIN chat c ON c.ROWID=j.chat_id WHERE m.text IS NOT NULL ORDER BY m.date DESC LIMIT 300''').fetchall()
    result=[]; seen=set()
    for who,txt,date in rows:
        if who in seen or not who or re.fullmatch(r'\+?\d{1,6}',who) or re.search(r'\b(verification|one.time|passcode|otp|security code|login code)\b',txt,re.I): continue
        seen.add(who); result.append({'thread':who,'excerpt':txt[:240],'date':date})
        if len(result)==10: break
    return result
def sessions():
    out=[]; p=H/'.codex/state_5.sqlite'
    if safe(p):
        with sqlite3.connect(f'file:{p}?mode=ro',uri=True,timeout=2) as db:
            for title,cwd,updated in db.execute('SELECT title,cwd,updated_at FROM threads WHERE archived=0 ORDER BY updated_at DESC LIMIT 80'):
                if not title or re.search(r'entity is working|desk artifacts|synthesi[sz]e|ambient worker|live.mac.context|Build the real-time Mac Live-Sync Sensor',title,re.I): continue
                out.append({'source':'codex','title':title[:200],'cwd':cwd,'updated_at':updated})
                if len(out)>=10: break
    base=H/'.claude/projects'; candidates=[]
    if safe(base):
        for d in base.iterdir():
            if not safe(d) or not d.is_dir(): continue
            try:
                for f in d.glob('*.jsonl'):
                    if safe(f): candidates.append((f.stat().st_mtime,f))
            except OSError: continue
    claude_count=0
    for m,p in sorted(candidates,reverse=True)[:100]:
        if claude_count>=6: break
        try:
            if m<time.time()-96*3600: continue
            with p.open() as fh:
                for line in fh:
                    
                    try: obj=json.loads(line)
                    except ValueError: continue
                    content=obj.get('message',{}).get('content','')
                    if obj.get('type')=='user' and isinstance(content,str) and content and not re.search(r'entity is working|desk artifacts|synthesi[sz]e|<command|conscious executive mind|personal OS|entity.s autonomous|entity.memory',content,re.I):
                        out.append({'source':'claude','title':content[:200], 'updated_at':int(m)}); claude_count+=1; break
        except Exception: continue
    return out[:18]
def gmail():
    p=H/'.entity/bin/sync_workspaces.py'
    if not safe(p): return []
    spec=importlib.util.spec_from_file_location('entity_sync',p); module=importlib.util.module_from_spec(spec); spec.loader.exec_module(module)
    raw=[]; gbin=shutil.which('gmail')
    if gbin:
        result=cmd([gbin,'readonly','search','in:inbox is:unread -category:promotions -category:social','--max','10'],8)
        for line in result.splitlines():
            m=re.match(r'^([0-9a-f]{12,20})\s+(.{18,34}?)\s{2,}(.{8,48}?)\s{2,}(.+)$',line.strip())
            if m: raw.append(dict(id=m.group(1), **{'from':m.group(2).strip()}, subject=m.group(3).strip(), date=m.group(4).strip(), source='gmail'))
    cache=H/'.entity/inbox_cache.json'
    if not raw and safe(cache): raw=json.loads(cache.read_text())
    result=[]; seen=set()
    for item in raw:
        subject=item.get('subject',''); key=re.sub(r'\s+',' ',subject).lower()[:42]
        if key in seen: continue
        blob=item.get('from','')+' '+subject
        if module.ALERT_MAIL_RE.search(blob): kind='alert'
        elif module.NOISE_MAIL_RE.search(blob): continue
        else: kind='human'
        seen.add(key); result.append(dict(item,kind=kind))
    return result[:6]
def main():
    snap={'generated_at':dt.datetime.now(dt.timezone.utc).isoformat(), 'machine':'mac'}; errors={}
    for name,fn in [('active_tabs',chrome_tabs),('recent_chrome',history),('recent_files',files),('recent_notes',notes),('recent_messages',messages),('recent_sessions',sessions),('gmail',gmail)]:
        try: snap[name]=fn()
        except Exception as e: snap[name]=[]; errors[name]=f'{type(e).__name__}: {e}'
    try: snap['frontmost_app'],snap['running_apps']=apps()
    except Exception as e: snap['frontmost_app']=''; snap['running_apps']=[]; errors['apps']=str(e)
    snap['errors']=errors
    fd,tmp=tempfile.mkstemp(prefix='.live-context-',dir=ROOT)
    try:
        with os.fdopen(fd,'w') as fh: json.dump(snap,fh,ensure_ascii=False,indent=2)
        os.chmod(tmp,0o600); os.replace(tmp,ROOT/'live_mac_context.json')
    finally:
        if os.path.exists(tmp): os.unlink(tmp)
    if '--print' in sys.argv:
        print(json.dumps({k:(v[:5] if isinstance(v,list) else v) for k,v in snap.items()},ensure_ascii=False,indent=2))
if __name__=='__main__': main()
