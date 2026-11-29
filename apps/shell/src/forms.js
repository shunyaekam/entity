/* forms.js: things drawn in their true form. A server is a box with lights, a person is a face,
   a message is a speech bubble, a photo is a polaroid. One draw function per form, plain canvas 2D,
   no dependencies, no state beyond small image caches. Used by app.js and dev/forms.html.

   window.Forms
     formOf(kind)                  → form name ('server', 'face', …) or null: the caller draws its own fallback
     draw(c, kind, x, y, size, o)  → draws the thing centred on x,y; size ≈ its width in px.
                                     Returns its body {x, y, w, h, k, form, shape} or null.
       o.id, o.label, o.sub, o.body   the SceneThing's words (body: a message's text, a photo's path/URL)
       o.state                        'idle' | 'working' | 'needs' | 'done', or smoothed o.w / o.am / o.d in 0..1
       o.now (s), o.alpha, o.hover (0..1), o.ghost (0..1: a dashed sketch), o.hum (runs 24/7),
       o.halo (default true: amber/cyan glow), o.still (no blinking), o.tail ([dx,dy]: where a
       message's person is), o.of (variant: which form to copy)
     flow(c, x1, y1, x2, y2, now, o) → a line with data moving along it as dots
     edgeLight(c, body, now, a)      → the cyan light of an agent running round a body
     box(kind, size)                 → [w, h] of the body at state idle

   State reads physically: working = light moves on the thing; needs = it comes forward (bigger,
   lifted toward you) in amber; done = it settles back and dims. */
(function(root){'use strict';
const clamp=(v,a=0,b=1)=>v<a?a:v>b?b:v;
const hashS=s=>{let h=2166136261;s=String(s);for(let i=0;i<s.length;i++){h^=s.charCodeAt(i);h=Math.imul(h,16777619)}return h>>>0};
function rng(s){return()=>{s|=0;s=s+0x6D2B79F5|0;let t=Math.imul(s^s>>>15,1|s);t=t+Math.imul(t^t>>>7,61|t)^t;return((t^t>>>14)>>>0)/4294967296}}
function rrect(c,x,y,w,h,r){r=Math.max(0,Math.min(r,w/2,h/2));c.beginPath();c.moveTo(x+r,y);c.arcTo(x+w,y,x+w,y+h,r);c.arcTo(x+w,y+h,x,y+h,r);c.arcTo(x,y+h,x,y,r);c.arcTo(x,y,x+w,y,r);c.closePath()}
const FONT='-apple-system,BlinkMacSystemFont,"SF Pro Text",system-ui,sans-serif';
const CW=[95,214,201],CA=[255,179,71];
const rgba=(c,a)=>`rgba(${c[0]},${c[1]},${c[2]},${clamp(a).toFixed(3)})`;
function glow(c,x,y,R,col,a){if(a<.003||R<.5)return;const g=c.createRadialGradient(x,y,0,x,y,R);g.addColorStop(0,rgba(col,a));g.addColorStop(.4,rgba(col,a*.35));g.addColorStop(1,rgba(col,0));c.fillStyle=g;c.fillRect(x-R,y-R,R*2,R*2)}
const lw=(s,k)=>Math.max(1,s*k);
const words=o=>[o.label,o.sub,o.body].filter(Boolean).join(' ');

/* ---------------- kind → form */
const ALIAS={
 node:'server',server:'server',machine:'server',host:'server',device:'server',service:'server',backend:'server',
 person:'face',face:'face',contact:'face',
 message:'message',chat:'message',sms:'message',mail:'message',email:'message',reply:'message',
 photo:'photo',image:'photo',picture:'photo',
 note:'note',text:'note',
 doc:'doc',document:'doc',file:'doc',pdf:'doc',paper:'doc',
 web:'web',link:'web',page:'web',site:'web',url:'web',browser:'web',
 calendar:'calendar',event:'calendar',schedule:'calendar',clock:'calendar',date:'calendar',
 video:'video',zoom:'video',meeting:'video',call:'video',camera:'video',
 code:'code',terminal:'code',repo:'code',shell:'code',script:'code',
 plan:'plan',blueprint:'plan',
 variant:'variant',
 cloud:'cloud',vps:'cloud'};
const formOf=k=>k==null?null:(ALIAS[String(k).toLowerCase()]||null);

/* ---------------- forms: each draws centred on 0,0 with width ≈ s */
const F={};

// node / server: a physical box. Lights: power (breathes when it runs 24/7), activity (blinks while working), status (amber when it needs you)
F.server={w:1,h:.62,shape:'rect',draw(c,s,o){
 const x0=-.47*s,y0=-.19*s,w=.9*s,h=.48*s,dx=.07*s,dy=.09*s,now=o.now;
 c.beginPath();c.moveTo(x0,y0);c.lineTo(x0+dx,y0-dy);c.lineTo(x0+w+dx,y0-dy);c.lineTo(x0+w,y0);c.closePath();c.fillStyle='#2c3541';c.fill();
 c.beginPath();c.moveTo(x0+w,y0);c.lineTo(x0+w+dx,y0-dy);c.lineTo(x0+w+dx,y0+h-dy);c.lineTo(x0+w,y0+h);c.closePath();c.fillStyle='#0e1319';c.fill();
 const g=c.createLinearGradient(0,y0,0,y0+h);g.addColorStop(0,'#212a35');g.addColorStop(1,'#141a21');c.fillStyle=g;c.fillRect(x0,y0,w,h);
 c.strokeStyle='rgba(255,255,255,.14)';c.lineWidth=lw(s,.01);c.lineJoin='round';
 c.beginPath();c.moveTo(x0,y0+h);c.lineTo(x0,y0);c.lineTo(x0+dx,y0-dy);c.lineTo(x0+w+dx,y0-dy);c.lineTo(x0+w+dx,y0+h-dy);c.lineTo(x0+w,y0+h);c.closePath();c.stroke();
 c.beginPath();c.moveTo(x0,y0);c.lineTo(x0+w,y0);c.lineTo(x0+w+dx,y0-dy);c.moveTo(x0+w,y0);c.lineTo(x0+w,y0+h);c.stroke();
 const lr=Math.max(1.1,s*.02),seed=hashS(o.id);
 for(let u=0;u<2;u++){const uy=y0+h*u/2,uh=h/2;
  if(u){c.strokeStyle='rgba(0,0,0,.55)';c.lineWidth=lw(s,.01);c.beginPath();c.moveTo(x0,uy);c.lineTo(x0+w,uy);c.stroke();
   c.strokeStyle='rgba(255,255,255,.06)';c.beginPath();c.moveTo(x0,uy+lw(s,.01));c.lineTo(x0+w,uy+lw(s,.01));c.stroke()}
  if(s>26){c.strokeStyle='rgba(0,0,0,.6)';c.lineWidth=lw(s,.014);c.beginPath();for(let k=0;k<6;k++){const vx=x0+w*.08+k*w*.04;c.moveTo(vx,uy+uh*.28);c.lineTo(vx,uy+uh*.72)}c.stroke()}
  const L=u?[1,1]:[0,1,2];
  L.forEach((kind,j)=>{const lx=x0+w*(.66+j*.1),ly=uy+uh*.5;let col,on;
   if(kind===0){col=[70,222,140];on=o.hum?.55+.45*Math.sin(now*2.1):.75}
   else if(kind===1){col=CW;on=o.w>.05&&(hashS(seed+u*977+((now*11)|0))&3)!==0?o.w:.04}
   else{col=CA;on=o.am>.05?o.am*(.6+.4*Math.sin(now*6)):.03}
   c.fillStyle=rgba(col,.22+.78*on);c.beginPath();c.arc(lx,ly,lr,0,7);c.fill();
   if(on>.2){c.save();c.globalCompositeOperation='lighter';glow(c,lx,ly,lr*5,col,.55*on);c.restore()}})}
 // hum: a faint wave off its side while it runs 24/7
 if(o.hum&&s>30){c.lineWidth=lw(s,.008);for(let k=0;k<2;k++){const p=((now*.6)+k*.5)%1;c.strokeStyle=`rgba(220,230,242,${(.22*(1-p)).toFixed(3)})`;
  c.beginPath();c.arc(x0+w+dx,y0+h*.35,s*(.05+.09*p),-.55,.55);c.stroke()}}
}};

// person: a face generated from the name. Skin tone, hair, eyes that blink, initials on the shirt
const SKIN=['#f0cdac','#e2ae88','#c88e66','#a56e4c','#7e5238','#5c3c2a'],HAIR=['#17110d','#2f2219','#5a3d26','#8f6a43','#cdb07c','#9b9b9b','#2a2236'];
const initials=n=>{const w=String(n).trim().split(/[\s._-]+/).filter(Boolean);return(w.length>1?w[0][0]+w[1][0]:String(n).slice(0,2)).toUpperCase()};
F.face={w:1,h:1,shape:'ellipse',draw(c,s,o){
 const R=s/2,key=String(o.label||o.id),h=hashS(key.toLowerCase()),hue=h%360,sk=SKIN[(h>>>4)%6],hc=HAIR[(h>>>8)%7],style=(h>>>12)%5;
 c.save();c.beginPath();c.arc(0,0,R,0,7);c.clip();
 const g=c.createLinearGradient(0,-R,0,R);g.addColorStop(0,`hsl(${hue},18%,26%)`);g.addColorStop(1,`hsl(${hue},18%,13%)`);c.fillStyle=g;c.fillRect(-R,-R,s,s);
 if(style===1||style===4){c.fillStyle=hc;c.beginPath();c.ellipse(0,R*.06,R*.47,R*.6,0,0,7);c.fill()}
 c.fillStyle=`hsl(${(h>>>16)%360},26%,33%)`;c.beginPath();c.ellipse(0,R*1.1,R*.8,R*.52,0,0,7);c.fill();
 c.fillStyle=sk;c.fillRect(-R*.13,R*.18,R*.26,R*.42);c.fillStyle='rgba(0,0,0,.16)';c.fillRect(-R*.13,R*.18,R*.26,R*.12);
 c.fillStyle=sk;for(const e of[-1,1]){c.beginPath();c.ellipse(e*R*.37,-R*.04,R*.07,R*.1,0,0,7);c.fill()}
 c.beginPath();c.ellipse(0,-R*.08,R*.37,R*.45,0,0,7);c.fill();
 c.fillStyle=hc;const px=(((h>>>20)%3)-1)*R*.14;
 if(style===2)c.globalAlpha*=.5;
 c.beginPath();c.moveTo(-R*.4,-R*.14);c.bezierCurveTo(-R*.46,-R*.72,R*.46,-R*.72,R*.4,-R*.14);c.quadraticCurveTo(px,-R*.42,-R*.4,-R*.14);c.fill();
 if(style===2)c.globalAlpha/=.5;
 if(style===3){c.beginPath();c.arc(0,-R*.62,R*.15,0,7);c.fill()}
 const am=o.am||0,d=o.d||0,ey=-R*.05,ex=R*.15,er=Math.max(.8,R*(.045+.012*am));
 const blink=!o.still&&((o.now+(h%997)/97)%4.7)<.13;
 c.strokeStyle='#1a1410';c.fillStyle='#1a1410';c.lineWidth=Math.max(.8,R*.035);c.lineCap='round';
 for(const e of[-1,1]){const x=e*ex;
  if(d>.6){c.beginPath();c.arc(x,ey+er*.6,er*1.3,Math.PI*1.15,Math.PI*1.85);c.stroke()}
  else if(blink){c.beginPath();c.moveTo(x-er,ey);c.lineTo(x+er,ey);c.stroke()}
  else{c.beginPath();c.arc(x,ey,er,0,7);c.fill();if(R>18){c.fillStyle='rgba(255,255,255,.8)';c.beginPath();c.arc(x+er*.35,ey-er*.35,er*.3,0,7);c.fill();c.fillStyle='#1a1410'}}}
 c.strokeStyle=hc;c.lineWidth=Math.max(.8,R*.04);const by=ey-R*(.12+.05*am);
 for(const e of[-1,1]){c.beginPath();c.moveTo(e*(ex-R*.08),by+R*.01);c.lineTo(e*(ex+R*.07),by-R*.01*(1+am));c.stroke()}
 c.strokeStyle='rgba(0,0,0,.2)';c.lineWidth=Math.max(.7,R*.03);c.beginPath();c.moveTo(0,ey+R*.06);c.lineTo(-R*.03,ey+R*.15);c.lineTo(R*.01,ey+R*.16);c.stroke();
 const my=R*.18,mw=R*.11;
 if(am>.4&&!d){c.fillStyle='#3a1f1a';c.beginPath();c.ellipse(0,my,mw*.55,R*.04,0,0,7);c.fill()}
 else{c.strokeStyle='#5a2e26';c.lineWidth=Math.max(.8,R*.035);c.beginPath();c.moveTo(-mw,my);c.quadraticCurveTo(0,my+R*(.04+.06*d),mw,my);c.stroke()}
 if(s>=44&&key){c.font=`600 ${Math.round(R*.2)}px ${FONT}`;c.textAlign='center';c.textBaseline='middle';c.fillStyle='rgba(255,255,255,.62)';c.fillText(initials(key),0,R*.8)}
 c.restore();
 c.strokeStyle='rgba(255,255,255,.28)';c.lineWidth=lw(s,.022);c.beginPath();c.arc(0,0,R-c.lineWidth/2,0,7);c.stroke();
}};

// message: a speech bubble; o.tail points at its person
function wrap(c,t,maxW,maxL){const ws=String(t).replace(/\s+/g,' ').trim().split(' '),L=[];let cur='';
 for(const w of ws){const n=cur?cur+' '+w:w;if(c.measureText(n).width<=maxW||!cur)cur=n;else{L.push(cur);cur=w;if(L.length===maxL)break}}
 if(L.length<maxL&&cur)L.push(cur);else if(cur&&L.length===maxL){let l=L[maxL-1];while(l&&c.measureText(l+'…').width>maxW)l=l.slice(0,-1);L[maxL-1]=l.replace(/\s+$/,'')+'…'}
 return L}
F.message={w:1,h:.62,shape:'rect',draw(c,s,o){
 const w=s,h=.46*s,x0=-w/2,y0=-h/2-.04*s,r=.13*s,t=o.tail||[-1,1],out=o.out;
 const side=t[1]>Math.abs(t[0])*.3?'b':t[0]<0?'l':'r';
 const fill=out?'#1f4a43':'#26323f';
 rrect(c,x0,y0,w,h,r);c.fillStyle=fill;c.fill();
 c.beginPath();
 if(side==='b'){const l=t[0]<=0,bx=l?x0+w*.16:x0+w*.84,tip=[bx+(l?-1:1)*w*.12,y0+h+s*.15];c.moveTo(bx-w*.07,y0+h-1);c.lineTo(tip[0],tip[1]);c.lineTo(bx+w*.07,y0+h-1)}
 else{const e=side==='l'?x0:x0+w,dir=side==='l'?-1:1;c.moveTo(e-dir,y0+h*.48);c.lineTo(e+dir*s*.13,y0+h*.78);c.lineTo(e-dir,y0+h*.8)}
 c.closePath();c.fill();
 rrect(c,x0,y0,w,h,r);c.strokeStyle='rgba(255,255,255,.1)';c.lineWidth=lw(s,.008);c.stroke();
 const txt=o.body||o.label;
 if(s>=60&&txt){const fs=Math.max(9,Math.round(s*.082));c.font=`${fs}px ${FONT}`;c.fillStyle='#dfe6ee';c.textAlign='left';c.textBaseline='top';
  const ml=Math.max(1,Math.floor(h*.82/(fs*1.28))),L=wrap(c,txt,w*.84,ml),ty=y0+(h-L.length*fs*1.28)/2+fs*.1;L.forEach((l,i)=>c.fillText(l,x0+w*.08,ty+i*fs*1.28))}
 else{c.fillStyle='rgba(223,230,238,.75)';for(let k=0;k<3;k++){const b=o.w>.05?Math.max(0,Math.sin(o.now*6-k*.9))*s*.03:0;c.beginPath();c.arc((k-1)*s*.11,y0+h/2-b,Math.max(1,s*.035),0,7);c.fill()}}
}};

// photo: a polaroid. The image is generated from the id, or loaded when body is an image path/URL
const PAL=[['#f6b47c','#7c4a6c','#2a1b2a'],['#a5d3ea','#2f6088','#11253a'],['#d9e4b8','#4f7550','#1b2a1f'],['#2c385a','#0b1020','#04060b'],['#eef2f5','#9db1c4','#475869'],['#f2d39a','#c9744a','#3a2418']];
const genCache=new Map(),srcCache=new Map();
function genPhoto(id){let cv=genCache.get(id);if(cv)return cv;const h=hashS(id),r=rng(h),p=PAL[h%PAL.length],W=160,H=140;
 cv=document.createElement('canvas');cv.width=W;cv.height=H;const x=cv.getContext('2d');
 const g=x.createLinearGradient(0,0,0,H);g.addColorStop(0,p[0]);g.addColorStop(1,p[1]);x.fillStyle=g;x.fillRect(0,0,W,H);
 x.fillStyle=h%PAL.length===3?'#e6ebf5':'rgba(255,244,226,.9)';x.beginPath();x.arc(W*(.2+r()*.6),H*(.22+r()*.14),W*.06,0,7);x.fill();
 x.fillStyle=p[2];x.globalAlpha=.55;x.beginPath();x.moveTo(0,H);let y0=.55+r()*.1;for(let k=0;k<=6;k++)x.lineTo(k*W/6,H*(y0+(r()-.5)*.14));x.lineTo(W,H);x.fill();
 x.globalAlpha=1;x.beginPath();x.moveTo(0,H);for(let k=0;k<=8;k++)x.lineTo(k*W/8,H*(.7+r()*.1));x.lineTo(W,H);x.fill();
 if(genCache.size>200)genCache.clear();genCache.set(id,cv);return cv}
const isImgSrc=b=>typeof b==='string'&&/^\s*(data:image\/|blob:|https?:\/\/\S+$|(file:\/\/|~?\/|\.{1,2}\/)\S*\.(png|jpe?g|gif|webp|avif|bmp|svg)\s*$)/i.test(b);
function resolveSrc(p){p=p.trim();if(/^(data:|blob:|https?:)/i.test(p))return p;
 const T=root.__TAURI__&&root.__TAURI__.core;if(/^(\/|~\/|file:\/\/)/.test(p)&&T&&T.convertFileSrc)return T.convertFileSrc(p.replace(/^file:\/\//,''));
 if(p.startsWith('/'))return'file://'+p;return p}
function loadImg(src){let e=srcCache.get(src);if(e)return e;e={ok:false,img:new Image()};e.img.onload=()=>{e.ok=e.img.naturalWidth>0};e.img.onerror=()=>{e.ok=false};
 try{e.img.src=(api.resolveSrc||resolveSrc)(src)}catch(_){}srcCache.set(src,e);return e}
F.photo={w:.84,h:1,shape:'rect',draw(c,s,o){
 c.rotate(((hashS(o.id)%9)-4)*.012);
 const w=.8*s,h=.96*s,x0=-w/2,y0=-h/2;
 rrect(c,x0,y0,w,h,s*.015);c.fillStyle='#ece8df';c.fill();
 const ix=x0+.05*s,iy=y0+.05*s,iw=w-.1*s,ih=h-.28*s;
 const L=isImgSrc(o.body)?loadImg(o.body):null,im=L&&L.ok?L.img:genPhoto(String(o.id));
 const sw=im.naturalWidth||im.width,sh=im.naturalHeight||im.height,k=Math.max(iw/sw,ih/sh),cw=iw/k,ch=ih/k;
 c.drawImage(im,(sw-cw)/2,(sh-ch)/2,cw,ch,ix,iy,iw,ih);
 c.strokeStyle='rgba(0,0,0,.18)';c.lineWidth=1;c.strokeRect(ix,iy,iw,ih);
 if(s>=80&&o.label){const fs=Math.round(s*.07);c.font=`${fs}px "Bradley Hand","Marker Felt","Segoe Print",${FONT}`;c.fillStyle='#4d4840';c.textAlign='center';c.textBaseline='middle';
  let t=String(o.label);while(t.length>3&&c.measureText(t).width>iw)t=t.slice(0,-2);if(t!==String(o.label))t+='…';c.fillText(t,0,y0+h-.12*s)}
}};

// note: a page with lines (a pen writes the last line while working). doc: a printed page
function page(c,s,o,paper,fold){const w=.7*s,h=.94*s,x0=-w/2,y0=-h/2,f=.14*s;
 c.beginPath();c.moveTo(x0,y0);c.lineTo(x0+w-f,y0);c.lineTo(x0+w,y0+f);c.lineTo(x0+w,y0+h);c.lineTo(x0,y0+h);c.closePath();c.fillStyle=paper;c.fill();
 c.beginPath();c.moveTo(x0+w-f,y0);c.lineTo(x0+w-f,y0+f);c.lineTo(x0+w,y0+f);c.closePath();c.fillStyle=fold;c.fill();return[x0,y0,w,h]}
F.note={w:.72,h:.96,shape:'rect',draw(c,s,o){const[x0,y0,w,h]=page(c,s,o,'#ebe6da','#cdc6b5'),r=rng(hashS(o.id));
 c.lineCap='round';c.strokeStyle='#5f5a52';c.lineWidth=lw(s,.03);c.beginPath();c.moveTo(x0+w*.14,y0+h*.13);c.lineTo(x0+w*(.5+r()*.18),y0+h*.13);c.stroke();
 const wr=o.w>.05?((o.now*.35)%1):1,nl=9,act=o.w>.05?Math.floor((o.now*.35)/1)%nl:-1;
 c.strokeStyle='#a39d91';c.lineWidth=lw(s,.016);
 for(let k=0;k<nl;k++){if(k===4){r();continue}const y=y0+h*(.25+k*.075),len=w*.72*(.55+r()*.45);if(act>=0&&k>act)continue;
  const L=k===act?len*wr:len;c.beginPath();c.moveTo(x0+w*.14,y);c.lineTo(x0+w*.14+L,y);c.stroke();
  if(k===act){c.save();c.globalCompositeOperation='lighter';glow(c,x0+w*.14+L,y,s*.05,CW,.8*o.w);c.restore()}}}};
F.doc={w:.72,h:.96,shape:'rect',draw(c,s,o){const[x0,y0,w,h]=page(c,s,o,'#e7ebef','#c3cad2'),r=rng(hashS(o.id)+7);
 c.fillStyle='#3e4855';c.fillRect(x0+w*.13,y0+h*.1,w*(.45+r()*.2),Math.max(1.5,h*.04));
 c.fillStyle=`hsl(${hashS(o.id)%360},18%,62%)`;c.fillRect(x0+w*.13,y0+h*.2,w*.74,h*.2);
 c.fillStyle='#9aa4af';for(let k=0;k<7;k++){const y=y0+h*(.47+k*.065);c.fillRect(x0+w*.13,y,w*.74*(k===6?.5:.82+r()*.18),Math.max(1,h*.018))}
 if(o.w>.05){const y=y0+h*(.17+((o.now*.25)%1)*.76);c.save();c.globalCompositeOperation='lighter';c.fillStyle=rgba(CW,.35*o.w);c.fillRect(x0,y,w,Math.max(1,h*.012));c.restore()}}};

// web / link: a browser card with a URL bar
const domainOf=o=>{const t=words(o),m=t.match(/https?:\/\/([^\/\s?#]+)/i)||t.match(/\b((?:[a-z0-9-]+\.)+[a-z]{2,})\b/i);return m?m[1].replace(/^www\./,''):''};
F.web={w:1,h:.74,shape:'rect',draw(c,s,o){
 const w=.98*s,h=.7*s,x0=-w/2,y0=-h/2,bar=.14*s;
 rrect(c,x0,y0,w,h,.05*s);c.fillStyle='#121a24';c.fill();c.save();c.clip();c.fillStyle='#1c2634';c.fillRect(x0,y0,w,bar);
 const r=rng(hashS(o.id));c.fillStyle=`hsl(${200+hashS(o.id)%120},22%,${32+r()*8}%)`;c.fillRect(x0+.06*s,y0+bar+.06*s,w-.12*s,.2*s);
 c.fillStyle='rgba(220,230,240,.32)';for(let k=0;k<3;k++)c.fillRect(x0+.06*s,y0+bar+.32*s+k*.065*s,(w-.16*s)*(.5+r()*.5),Math.max(1,.025*s));
 if(o.w>.05){const p=(o.now*.45)%1;c.fillStyle=rgba(CW,.9*o.w);c.fillRect(x0,y0+bar-Math.max(1,s*.012),w*p,Math.max(1,s*.012))}
 c.restore();rrect(c,x0,y0,w,h,.05*s);c.strokeStyle='rgba(255,255,255,.14)';c.lineWidth=lw(s,.01);c.stroke();
 c.fillStyle='rgba(255,255,255,.3)';for(let k=0;k<3;k++){c.beginPath();c.arc(x0+.06*s+k*.045*s,y0+bar/2,Math.max(.8,s*.014),0,7);c.fill()}
 const ux=x0+.21*s,uw=w-.27*s,uh=bar*.6;rrect(c,ux,y0+bar*.2,uw,uh,uh/2);c.fillStyle='#0c121a';c.fill();
 if(s>=70){const d=domainOf(o);const fs=Math.max(8,Math.round(s*.052));c.font=`${fs}px ${FONT}`;c.textAlign='left';c.textBaseline='middle';
  c.fillStyle='rgba(200,214,228,.45)';c.fillText('⌕',ux+uh*.35,y0+bar/2);if(!d){c.fillStyle='rgba(220,230,240,.18)';c.fillRect(ux+uh*1.05,y0+bar/2-Math.max(1,s*.012),uw*.45,Math.max(1.5,s*.024))}c.fillStyle='rgba(220,230,240,.75)';let t=d;while(t.length>3&&c.measureText(t).width>uw-uh*1.4)t=t.slice(0,-1);c.fillText(t,ux+uh*1.05,y0+bar/2+.5)}
}};

// calendar: a page with the month and the day
const MON=['jan','feb','mar','apr','may','jun','jul','aug','sep','oct','nov','dec'];
function dateOf(o){const t=words(o).toLowerCase(),now=new Date();let m;
 if(m=t.match(/(\d{4})-(\d{2})-(\d{2})/))return{m:+m[2]-1,d:+m[3]};
 const mi=MON.join('|');
 if(m=t.match(new RegExp(`\\b(${mi})[a-z]*\\.?\\s+(\\d{1,2})\\b`)))return{m:MON.indexOf(m[1]),d:+m[2]};
 if(m=t.match(new RegExp(`\\b(\\d{1,2})(?:st|nd|rd|th)?\\s+(${mi})`)))return{m:MON.indexOf(m[2]),d:+m[1]};
 if(/\btomorrow\b/.test(t))now.setDate(now.getDate()+1);
 return{m:now.getMonth(),d:now.getDate()}}
F.calendar={w:.84,h:.9,shape:'rect',draw(c,s,o){
 const w=.78*s,h=.8*s,x0=-w/2,y0=-h/2+.04*s,hd=.23*s,dt=dateOf(o);
 rrect(c,x0,y0,w,h,.05*s);c.fillStyle='#ecebe6';c.fill();c.save();c.clip();c.fillStyle='#c4483e';c.fillRect(x0,y0,w,hd);c.restore();
 c.fillStyle='#2a2f36';c.strokeStyle='rgba(255,255,255,.35)';c.lineWidth=lw(s,.008);
 for(const e of[-1,1]){rrect(c,e*w*.26-s*.022,y0-s*.06,s*.044,s*.11,s*.02);c.fill();c.stroke()}
 c.textAlign='center';c.textBaseline='middle';
 if(s>=36){c.fillStyle='#fff';c.font=`600 ${Math.round(hd*.48)}px ${FONT}`;c.fillText(MON[dt.m].toUpperCase(),0,y0+hd*.56);
  c.fillStyle=o.am>.3?'#b5651d':'#23272d';c.font=`700 ${Math.round(h*.42)}px ${FONT}`;c.fillText(String(dt.d),0,y0+hd+(h-hd)*.52)}
 else{c.fillStyle='#8a8f96';for(let i=0;i<3;i++)for(let j=0;j<2;j++)c.fillRect(x0+w*(.2+i*.25),y0+hd+(h-hd)*(.3+j*.35),w*.12,(h-hd)*.15)}
}};

// video / zoom: a meeting screen, people in tiles, a camera light
F.video={w:1,h:.72,shape:'rect',draw(c,s,o){
 const w=.98*s,h=.66*s,x0=-w/2,y0=-h/2,bz=.035*s,sx=x0+bz,sy=y0+bz*1.4,sw=w-bz*2,sh=h-bz*2.4,cb=.1*s;
 rrect(c,x0,y0,w,h,.05*s);c.fillStyle='#1b222b';c.fill();c.strokeStyle='rgba(255,255,255,.13)';c.lineWidth=lw(s,.01);c.stroke();
 rrect(c,sx,sy,sw,sh,.02*s);c.fillStyle='#0a1018';c.fill();
 const live=o.w>.05;c.fillStyle=live?'#5fe08a':'#3a4450';c.beginPath();c.arc(0,y0+bz*.7,Math.max(.8,s*.01),0,7);c.fill();
 if(live){c.save();c.globalCompositeOperation='lighter';glow(c,0,y0+bz*.7,s*.04,[95,224,138],.6*o.w);c.restore()}
 const g=s*.014,tw=(sw-g*3)/2,th=(sh-cb-g*3)/2,hb=hashS(o.id),act=live?Math.floor(o.now*.7)%4:-1;
 for(let k=0;k<4;k++){const tx=sx+g+(k%2)*(tw+g),ty=sy+g+((k/2)|0)*(th+g),hue=(hb+k*83)%360;
  rrect(c,tx,ty,tw,th,s*.012);c.fillStyle=`hsl(${hue},14%,19%)`;c.fill();
  if(s>=40){c.save();c.clip();c.fillStyle=SKIN[(hb>>>(k*3))%6];c.beginPath();c.arc(tx+tw/2,ty+th*.42,th*.2,0,7);c.fill();
   c.fillStyle=`hsl(${(hue+150)%360},24%,34%)`;c.beginPath();c.ellipse(tx+tw/2,ty+th*1.02,tw*.32,th*.36,0,0,7);c.fill();c.restore()}
  if(k===act){rrect(c,tx,ty,tw,th,s*.012);c.strokeStyle=rgba(CW,.9*o.w);c.lineWidth=lw(s,.012);c.stroke()}}
 const cy=sy+sh-cb/2;[[-1,'#4a5562'],[0,'#d9453d'],[1,'#4a5562']].forEach(([k,col])=>{c.fillStyle=col;c.beginPath();c.arc(k*s*.08,cy,Math.max(1,s*.026),0,7);c.fill()});
}};

// code: a terminal window; lines scroll while an agent works in it
F.code={w:1,h:.7,shape:'rect',draw(c,s,o){
 const w=.98*s,h=.66*s,x0=-w/2,y0=-h/2,bar=.11*s,hb=hashS(o.id);
 rrect(c,x0,y0,w,h,.05*s);c.fillStyle='#0a0e13';c.fill();c.save();c.clip();c.fillStyle='#1b222b';c.fillRect(x0,y0,w,bar);
 const top=y0+bar+.05*s,lh=.075*s,n=Math.max(1,Math.floor((h-bar-.07*s)/lh)),sc=o.w>.05?o.now*1.6:0,base=Math.floor(sc),fr=sc-base;
 c.beginPath();c.rect(x0,top-lh*.2,w,n*lh);c.clip();
 for(let i=0;i<=n;i++){const idx=i+base,r=rng(hb+idx*131),y=top+(i-fr)*lh,bh=Math.max(1,lh*.34),x=x0+.06*s;
  if(i===n&&!fr)break;
  if(r()<.32){c.fillStyle='#5fbf73';c.fillRect(x,y,s*.03,bh);c.fillStyle='rgba(225,232,240,.75)';c.fillRect(x+s*.05,y,w*(.15+r()*.35),bh)}
  else{c.fillStyle=r()<.25?'rgba(95,214,201,.6)':'rgba(170,182,196,.45)';c.fillRect(x+(r()<.3?s*.05:0),y,w*(.2+r()*.55),bh)}}
 c.restore();
 const cyy=top+(n-1)*lh+lh*.0;if((o.now*(o.w>.05?4:1.6)|0)%2===0){c.fillStyle='rgba(225,232,240,.85)';c.fillRect(x0+.06*s,cyy+lh*.5,s*.03,Math.max(1,lh*.34))}
 rrect(c,x0,y0,w,h,.05*s);c.strokeStyle='rgba(255,255,255,.14)';c.lineWidth=lw(s,.01);c.stroke();
 ['#c45c55','#c9a64a','#5fae63'].forEach((col,k)=>{c.fillStyle=col;c.beginPath();c.arc(x0+.06*s+k*.045*s,y0+bar/2,Math.max(.8,s*.014),0,7);c.fill()});
}};

// plan: a blueprint sheet, rolled at one edge
F.plan={w:1,h:.72,shape:'rect',draw(c,s,o){
 const w=.9*s,h=.66*s,x0=-w/2-.03*s,y0=-h/2;
 const g=c.createLinearGradient(x0,y0,x0+w,y0+h);g.addColorStop(0,'#1f5288');g.addColorStop(1,'#153c66');c.fillStyle=g;c.fillRect(x0,y0,w,h);
 if(s>=30){c.strokeStyle='rgba(255,255,255,.07)';c.lineWidth=.6;c.beginPath();const st=Math.max(4,s*.05);for(let x=x0+st;x<x0+w;x+=st){c.moveTo(x,y0);c.lineTo(x,y0+h)}for(let y=y0+st;y<y0+h;y+=st){c.moveTo(x0,y);c.lineTo(x0+w,y)}c.stroke()}
 c.strokeStyle='rgba(235,244,255,.38)';c.lineWidth=lw(s,.006);c.strokeRect(x0+.03*s,y0+.03*s,w-.06*s,h-.06*s);
 c.strokeStyle='rgba(235,244,255,.88)';c.lineWidth=lw(s,.012);const bw=.13*s,bh=.1*s,cy=y0+h*.4;
 const bx=[.2,.47,.74].map(f=>x0+w*f);bx.forEach(x=>c.strokeRect(x-bw/2,cy-bh/2,bw,bh));
 c.beginPath();for(let k=0;k<2;k++){c.moveTo(bx[k]+bw/2,cy);c.lineTo(bx[k+1]-bw/2,cy);c.moveTo(bx[k+1]-bw/2-s*.02,cy-s*.015);c.lineTo(bx[k+1]-bw/2,cy);c.lineTo(bx[k+1]-bw/2-s*.02,cy+s*.015)}c.stroke();
 c.setLineDash([Math.max(2,s*.015),Math.max(2,s*.015)]);c.beginPath();c.moveTo(bx[2],cy+bh/2);c.lineTo(bx[2],cy+bh*1.3);c.lineTo(bx[0],cy+bh*1.3);c.lineTo(bx[0],cy+bh/2);c.stroke();c.setLineDash([]);
 c.strokeStyle='rgba(235,244,255,.55)';c.lineWidth=lw(s,.008);const tx=x0+w*.6,ty=y0+h*.72;c.strokeRect(tx,ty,w*.33,h*.2);c.beginPath();c.moveTo(tx,ty+h*.1);c.lineTo(tx+w*.33,ty+h*.1);c.stroke();
 const rx=x0+w,rg=c.createLinearGradient(rx,0,rx+.06*s,0);rg.addColorStop(0,'#2b6fae');rg.addColorStop(.5,'#5b97d0');rg.addColorStop(1,'#123458');c.fillStyle=rg;rrect(c,rx-.005*s,y0-.015*s,.065*s,h+.03*s,.03*s);c.fill();
 if(o.w>.05){const p=(o.now*.4)%1;c.save();c.globalCompositeOperation='lighter';glow(c,x0+w*p,cy+bh*1.3,s*.06,CW,.7*o.w);c.restore()}
}};

// variant: two ghost copies side by side, forked from one point
F.variant={w:1.1,h:.8,shape:'rect',draw(c,s,o){
 const of=formOf(o.of);c.strokeStyle='rgba(220,230,242,.35)';c.lineWidth=lw(s,.01);c.beginPath();c.moveTo(0,-.4*s);c.lineTo(0,-.35*s);c.lineTo(-.27*s,-.3*s);c.moveTo(0,-.35*s);c.lineTo(.27*s,-.3*s);c.stroke();
 for(const k of[-1,1]){c.save();c.translate(k*.27*s,.04*s);c.globalAlpha*=.6;
  if(of&&F[of]&&of!=='variant')F[of].draw(c,s*.46,o);
  else{rrect(c,-.22*s,-.3*s,.44*s,.6*s,.04*s);c.fillStyle='rgba(200,215,235,.06)';c.fill();c.setLineDash([Math.max(2,s*.025),Math.max(2,s*.02)]);c.strokeStyle='rgba(220,230,242,.6)';c.lineWidth=lw(s,.01);c.stroke();c.setLineDash([]);
   c.fillStyle='rgba(220,230,242,.55)';c.strokeStyle='rgba(220,230,242,.4)';c.beginPath();c.moveTo(-.12*s,0);c.lineTo(.12*s,0);c.stroke();for(const x of[-.12,0,.12]){c.beginPath();c.arc(x*s,0,Math.max(1,s*.025),0,7);c.fill()}}
  c.restore()}}};

// cloud: a cloud
F.cloud={w:1,h:.62,shape:'ellipse',draw(c,s,o){
 // drawn once per size into its own canvas, so a dimmed cloud stays one solid shape
 const q=Math.max(8,Math.round(s/4)*4),key='cloud'+q;let cv=genCache.get(key);
 if(!cv){cv=document.createElement('canvas');cv.width=Math.ceil(q*1.1);cv.height=Math.ceil(q*.8);const x=cv.getContext('2d');x.translate(cv.width/2,cv.height/2+q*.02);
  const B=[[-.26,.06,.17],[-.05,-.08,.23],[.2,-.01,.19],[.34,.1,.12]],R=[-.34,.06,.74,.18];
  const shape=()=>{x.beginPath();for(const[bx,by,r]of B){x.moveTo(bx*q+r*q,by*q);x.arc(bx*q,by*q,r*q,0,7)}x.rect(R[0]*q,R[1]*q,R[2]*q,R[3]*q)};
  x.lineWidth=lw(q,.035);x.strokeStyle='rgba(235,242,250,.55)';x.lineJoin='round';shape();x.stroke();
  const g=x.createLinearGradient(0,-.3*q,0,.25*q);g.addColorStop(0,'#b4c3d6');g.addColorStop(1,'#6c7e97');x.fillStyle=g;shape();x.fill();genCache.set(key,cv)}
 const k=s/q;c.drawImage(cv,-cv.width*k/2,-cv.height*k/2-q*.02*k,cv.width*k,cv.height*k);
 if(o.w>.05){c.save();c.globalCompositeOperation='lighter';for(let k=0;k<3;k++){const p=((o.now*.8)+k/3)%1;c.fillStyle=rgba(CW,.8*o.w*(1-p));c.fillRect((-.15+k*.15)*s,(.26+p*.15)*s,Math.max(1,s*.012),s*.04)}c.restore()}
}};

/* ---------------- the frame: state, read physically */
function bodyOf(f,x,y,s,k){const d=F[f];return{x,y,w:d.w*s*k,h:d.h*s*k,k,form:f,shape:d.shape}}
function edgeLight(c,b,now,a){if(a<.01)return;const R=clamp(Math.min(b.w,b.h)*.09,3,9);c.save();c.globalCompositeOperation='lighter';
 const per=2*(b.w+b.h),x0=b.x-b.w/2,y0=b.y-b.h/2;
 for(let j=0;j<8;j++){const t=((now*.22-j*.008)%1+1)%1;let px,py;
  if(b.shape==='ellipse'){const an=t*Math.PI*2-Math.PI/2;px=b.x+Math.cos(an)*b.w*.52;py=b.y+Math.sin(an)*b.h*.52}
  else{let d=t*per;if(d<b.w){px=x0+d;py=y0}else if((d-=b.w)<b.h){px=x0+b.w;py=y0+d}else if((d-=b.h)<b.w){px=x0+b.w-d;py=y0+b.h}else{d-=b.w;px=x0;py=y0+b.h-d}}
  glow(c,px,py,j?R*.45:R,CW,(j?.35*(1-j/8):.9)*a)}c.restore()}
function draw(c,kind,x,y,s,o={}){
 const f=formOf(kind);if(!f||!(s>1))return null;const a=o.alpha==null?1:o.alpha;if(a<.003)return null;
 const st=o.state||'idle',now=o.now==null?performance.now()/1000:o.now;
 const w=o.w==null?+(st==='working'):o.w,am=o.am==null?+(st==='needs'):o.am,d=o.d==null?+(st==='done'):o.d,hov=o.hover||0,ghost=o.ghost||0;
 const S=Object.assign({},o,{id:String(o.id??o.label??kind),w,am,d,now});
 // needs: it comes forward (bigger, lifted toward you). done: it settles back a little
 const k=(1+.13*am+.05*hov)*(1-.05*d),lift=s*.06*am,cy=y-lift,b=bodyOf(f,x,cy,s,k);
 c.save();
 if(o.halo!==false){c.globalCompositeOperation='lighter';const R=Math.max(b.w,b.h)*.95;
  if(am>.01)glow(c,x,cy,R,CA,.3*am*a*(.8+.2*Math.sin(now*3.2)));if(w>.01)glow(c,x,cy,R*.9,CW,.07*w*a);c.globalCompositeOperation='source-over'}
 c.globalAlpha=a*(1-.4*d)*(1-.55*ghost);c.translate(x,cy);c.scale(k,k);c.lineCap='round';
 F[f].draw(c,s,S);
 c.restore();
 if(ghost>.02){c.save();c.setLineDash([Math.max(3,s*.05),Math.max(3,s*.05)]);c.strokeStyle=`rgba(220,230,242,${(.45*ghost*a).toFixed(3)})`;c.lineWidth=1;
  if(b.shape==='ellipse'){c.beginPath();c.ellipse(b.x,b.y,b.w*.56,b.h*.56,0,0,7)}else rrect(c,b.x-b.w/2-3,b.y-b.h/2-3,b.w+6,b.h+6,6);c.stroke();c.restore()}
 if(w>.02)edgeLight(c,b,now,w*a);
 return b}

// data moving along a wire: dots travel from (x1,y1) to (x2,y2)
function flow(c,x1,y1,x2,y2,now,o={}){const a=o.alpha==null?1:o.alpha;if(a<.003)return;
 const col=o.col||[200,212,226],dot=o.dot||col,L=Math.hypot(x2-x1,y2-y1);if(L<2)return;
 const lw=o.lw||1,sp=o.speed==null?40:o.speed,gap=o.gap||16,ux=(x2-x1)/L,uy=(y2-y1)/L;
 c.save();c.strokeStyle=rgba(col,(o.line==null?.22:o.line)*a);c.lineWidth=lw;c.lineCap='round';c.beginPath();c.moveTo(x1,y1);c.lineTo(x2,y2);c.stroke();
 const off=((now*sp)%gap+gap)%gap,R=o.r||Math.max(1.2,lw*1.3);if(o.glow)c.globalCompositeOperation='lighter';
 for(let d=off;d<L;d+=gap){const f=Math.min(1,d/(gap*1.3),(L-d)/(gap*1.3)),px=x1+ux*d,py=y1+uy*d,al=(o.dots==null?.85:o.dots)*a*f;
  if(o.glow)glow(c,px,py,R*3.2,dot,al);else{c.fillStyle=rgba(dot,al);c.beginPath();c.arc(px,py,R,0,7);c.fill()}}
 c.restore()}

const api={formOf,draw,flow,edgeLight,glow,box:(kind,s)=>{const f=formOf(kind);return f?[F[f].w*s,F[f].h*s]:null},
 forms:Object.keys(F),kinds:Object.keys(ALIAS),isImgSrc,resolveSrc:null,initials};
root.Forms=api;
})(typeof window!=='undefined'?window:globalThis);
