/* entity shell: a blank screen that draws whatever Scene the core sends.
   Protocol: see ../README.md. Drawing code is lifted from the approved mockup (6-blank.html). */
(()=>{'use strict';
const $=i=>document.getElementById(i);
const clamp=(v,a=0,b=1)=>v<a?a:v>b?b:v, lerp=(a,b,t)=>a+(b-a)*t, ease=t=>(t=clamp(t),t*t*(3-2*t));
const io=t=>(t=clamp(t),t<.5?4*t*t*t:1-Math.pow(-2*t+2,3)/2);
function rng(s){return()=>{s|=0;s=s+0x6D2B79F5|0;let t=Math.imul(s^s>>>15,1|s);t=t+Math.imul(t^t>>>7,61|t)^t;return((t^t>>>14)>>>0)/4294967296}}
const gauss=r=>(r()+r()+r()+r()-2)*0.85;
const hashS=s=>{let h=2166136261;s=String(s);for(let i=0;i<s.length;i++){h^=s.charCodeAt(i);h=Math.imul(h,16777619)}return h>>>0};
const esc=s=>String(s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
function rrect(c,x,y,w,h,r){r=Math.min(r,w/2,h/2);c.beginPath();c.moveTo(x+r,y);c.arcTo(x+w,y,x+w,y+h,r);c.arcTo(x+w,y+h,x,y+h,r);c.arcTo(x,y+h,x,y,r);c.arcTo(x,y,x+w,y,r);c.closePath()}
const FONT='-apple-system,BlinkMacSystemFont,"SF Pro Text",system-ui,sans-serif';
const tnow=()=>performance.now()/1000;
// things in their true form (src/forms.js); without it the shell falls back to the sprites below
const FM=window.Forms||null,formOf=k=>FM?FM.formOf(k):null;
if(window.__TAURI_INTERNALS__&&/Mac/.test(navigator.platform))document.body.classList.add('mac');

/* ---------------- canvases */
const sc=$('scene'),X=sc.getContext('2d');
const Lc=[null,$('l1'),$('l2'),$('l3')],Lx=Lc.map(c=>c&&c.getContext('2d'));
let W=0,H=0,U=0,DPR=1;

/* ---------------- sprites: things in their true form */
const SZ=128;
function mk(fn){const c=document.createElement('canvas');c.width=c.height=SZ;const x=c.getContext('2d');x.lineCap=x.lineJoin='round';fn(x,SZ);return c}
function faceS(h,sat=16){return mk((x,s)=>{x.save();x.beginPath();x.arc(s/2,s/2,s/2-3,0,7);x.clip();
  const g=x.createLinearGradient(0,0,0,s);g.addColorStop(0,`hsl(${h},${sat}%,27%)`);g.addColorStop(1,`hsl(${h},${sat}%,15%)`);x.fillStyle=g;x.fillRect(0,0,s,s);
  x.fillStyle=`hsl(${h},${sat+4}%,60%)`;x.beginPath();x.arc(s/2,s*.41,s*.17,0,7);x.fill();
  x.beginPath();x.ellipse(s/2,s*1.0,s*.35,s*.3,0,0,7);x.fill();x.restore();
  x.strokeStyle='rgba(255,255,255,.3)';x.lineWidth=2.5;x.beginPath();x.arc(s/2,s/2,s/2-3,0,7);x.stroke()})}
const PAL=[['#f6b47c','#7c4a6c','#2a1b2a'],['#a5d3ea','#2f6088','#11253a'],['#d9e4b8','#4f7550','#1b2a1f'],['#2c385a','#0b1020','#04060b'],['#eef2f5','#9db1c4','#475869'],['#f2d39a','#c9744a','#3a2418']];
function photoS(i){const r=rng(100+i);return mk((x,s)=>{const p=PAL[i%PAL.length];rrect(x,8,18,s-16,s-36,9);x.save();x.clip();
  const g=x.createLinearGradient(0,18,0,s-18);g.addColorStop(0,p[0]);g.addColorStop(1,p[1]);x.fillStyle=g;x.fillRect(0,0,s,s);
  x.fillStyle=i%PAL.length===3?'#e6ebf5':'rgba(255,244,226,.9)';x.beginPath();x.arc(s*(.28+r()*.44),s*(.34+r()*.1),s*.055,0,7);x.fill();
  x.fillStyle=p[2];x.globalAlpha=.55;x.beginPath();x.moveTo(0,s);let y0=.58+r()*.1;for(let k=0;k<=6;k++)x.lineTo(k*s/6,s*(y0+(r()-.5)*.12));x.lineTo(s,s);x.fill();
  x.globalAlpha=1;x.beginPath();x.moveTo(0,s);for(let k=0;k<=8;k++)x.lineTo(k*s/8,s*(.68+r()*.1));x.lineTo(s,s);x.fill();x.restore();
  x.strokeStyle='rgba(255,255,255,.16)';x.lineWidth=2;rrect(x,8,18,s-16,s-36,9);x.stroke()})}
function noteS(i){const r=rng(200+i);return mk((x,s)=>{x.fillStyle='#ebe6da';rrect(x,s*.19,s*.07,s*.62,s*.86,5);x.fill();
  x.strokeStyle='#5f5a52';x.lineWidth=4;x.beginPath();x.moveTo(s*.27,s*.18);x.lineTo(s*(.45+r()*.15),s*.18);x.stroke();
  x.strokeStyle='#a39d91';x.lineWidth=2.4;for(let k=0;k<9;k++){const y=s*(.29+k*.068);if(k===4)continue;x.beginPath();x.moveTo(s*.27,y);x.lineTo(s*(.27+.22+r()*.28),y);x.stroke()}
  if(i%2){x.strokeStyle='#7d8a9a';x.lineWidth=2;x.beginPath();x.arc(s*.62,s*.8,s*.06,0,7);x.stroke()}})}
function webS(i){const r=rng(300+i);return mk((x,s)=>{x.fillStyle='#121a24';rrect(x,6,s*.14,s-12,s*.72,8);x.fill();x.strokeStyle='rgba(255,255,255,.14)';x.lineWidth=2;x.stroke();
  x.fillStyle='#1c2634';rrect(x,6,s*.14,s-12,14,8);x.fill();x.fillStyle='rgba(255,255,255,.3)';for(let k=0;k<3;k++){x.beginPath();x.arc(16+k*9,s*.14+7,2.4,0,7);x.fill()}
  x.fillStyle=`hsl(${200+i*37%120},22%,${32+r()*8}%)`;rrect(x,16,s*.14+22,s-32,s*.24,4);x.fill();
  x.fillStyle='rgba(220,230,240,.34)';for(let k=0;k<3;k++)x.fillRect(16,s*.58+k*11,(s-40)*(.5+r()*.5),4)})}
function diagS(i){return mk((x,s)=>{x.fillStyle='#0b121a';rrect(x,8,8,s-16,s-16,12);x.fill();x.strokeStyle='rgba(255,255,255,.14)';x.lineWidth=2;x.stroke();
  const Lr=[2,3+(i%2),2],pts=Lr.map((n,l)=>Array.from({length:n},(_,k)=>[s*(.26+l*.24),s*(.5+(k-(n-1)/2)*.2)]));
  x.strokeStyle='rgba(220,230,240,.28)';x.lineWidth=1.6;for(let l=0;l<2;l++)for(const a of pts[l])for(const b of pts[l+1]){x.beginPath();x.moveTo(a[0],a[1]);x.lineTo(b[0],b[1]);x.stroke()}
  for(const L of pts)for(const p of L){x.fillStyle='#0b121a';x.beginPath();x.arc(p[0],p[1],7,0,7);x.fill();x.strokeStyle='rgba(235,242,250,.8)';x.lineWidth=2;x.stroke()}})}
function physS(i){const r=rng(500+i);return mk((x,s)=>{x.fillStyle='#ece8de';rrect(x,10,14,s-20,s-28,5);x.fill();
  x.strokeStyle='#7a766d';x.lineWidth=2.2;for(let k=0;k<2;k++){x.beginPath();x.moveTo(22,30+k*10);x.lineTo(22+30+r()*40,30+k*10);x.stroke()}
  x.strokeStyle='#9a958b';x.lineWidth=1.5;x.beginPath();x.moveTo(22,s*.82);x.lineTo(s-22,s*.82);x.moveTo(26,s*.48);x.lineTo(26,s*.86);x.stroke();
  x.strokeStyle='#2a3440';x.lineWidth=2.6;x.beginPath();const f=2+r()*3,d=1.5+r()*2;for(let k=0;k<=60;k++){const t=k/60;x.lineTo(26+t*(s-52),s*.66-Math.sin(t*f*Math.PI)*Math.exp(-t*d)*s*.15)}x.stroke()})}
function placeS(i){const r=rng(600+i);return mk((x,s)=>{rrect(x,8,8,s-16,s-16,12);x.save();x.clip();x.fillStyle='#17201b';x.fillRect(0,0,s,s);
  x.fillStyle='#152231';x.beginPath();x.ellipse(s*(.2+r()*.6),s*(.8+r()*.2),s*.35,s*.2,r(),0,7);x.fill();
  x.fillStyle='#202b24';for(let k=0;k<7;k++)x.fillRect(r()*s,r()*s,14+r()*20,10+r()*18);
  x.strokeStyle='#3a4741';x.lineWidth=4;for(let k=0;k<4;k++){x.beginPath();x.moveTo(r()*s,0);x.quadraticCurveTo(r()*s,r()*s,r()*s,s);x.stroke()}
  x.restore();x.strokeStyle='rgba(255,255,255,.14)';x.lineWidth=2;rrect(x,8,8,s-16,s-16,12);x.stroke();
  x.fillStyle='rgba(0,0,0,.35)';x.beginPath();x.ellipse(s/2,s*.66,9,3,0,0,7);x.fill();
  x.fillStyle='#f1f4f8';x.beginPath();x.arc(s/2,s*.42,11,Math.PI*.85,Math.PI*2.15);x.lineTo(s/2,s*.64);x.closePath();x.fill();x.fillStyle='#17201b';x.beginPath();x.arc(s/2,s*.42,4,0,7);x.fill()})}
const NAMES=['Maya','Jonas','Aiko','Leo','Sara','Tomás','Noor','Ivan'];
const SPR={face:[],photo:[],note:[],web:[],diag:[],phys:[],place:[]};
for(let i=0;i<8;i++){SPR.face.push(FM?mk((x,s)=>FM.draw(x,'face',s/2,s/2,s-6,{id:NAMES[i],label:NAMES[i],now:0,still:true,halo:false})):faceS(i*45+15,10+i%3*6));SPR.photo.push(photoS(i));SPR.note.push(noteS(i));SPR.web.push(webS(i));SPR.diag.push(diagS(i));SPR.phys.push(physS(i));SPR.place.push(placeS(i))}
// scene/depth kind → sprite family
const KIND={photo:'photo',image:'photo',video:'photo',note:'note',doc:'note',text:'note',mail:'note',message:'note',file:'note',web:'web',page:'web',site:'web',place:'place',map:'place',face:'face',person:'face',code:'diag',diag:'diag',model:'diag',ml:'diag',project:'diag',phys:'phys',paper:'phys',chart:'phys',plot:'phys'};
const fam=k=>KIND[k]||'note';
const faceCache={};
function faceFor(id){const h=hashS(id);return faceCache[id]||(faceCache[id]=FM?mk((x,s)=>FM.draw(x,'face',s/2,s/2,s-6,{id,label:id,now:0,still:true,halo:false})):faceS(h%360,14+h%11))}
const sprFor=(kind,id)=>fam(kind)==='face'?faceFor(id):SPR[fam(kind)][hashS(id)&7];

/* ---------------- depth content: {"depth":{today,clusters,span}} or the built-in sample */
const SAMPLE={
 today:[{id:'photo-morning',kind:'photo',label:'Photo · this morning'},{id:'note-entropy',kind:'note',label:'Note · entropy ideas'},
  {id:'page-reading',kind:'web',label:'Page · I\'m reading it',state:'working'},{id:'maya',kind:'person',label:'Maya'},
  {id:'ml-project',kind:'code',label:'ML project'},{id:'cafe',kind:'place',label:'Café · lunch'}],
 clusters:[{id:'people',name:'People',count:1284,kind:'person',size:100},{id:'physics',name:'Physics',count:3912,kind:'paper',size:90},
  {id:'ml',name:'ML project',count:6407,kind:'code',size:110},{id:'web',name:'Web',count:21330,kind:'web',size:80},
  {id:'places',name:'Places',count:2155,kind:'place',size:80},{id:'photos',name:'Photos',count:48210,kind:'photo',size:260}],
 span:[2007,2026]};
const SLOT_T=[[-.35,-.1,.17],[-.12,-.21,.15],[.16,-.17,.17],[-.23,.16,.105],[.04,.15,.14],[.32,.12,.13]];
const SLOT_C=[[-.56,-.42,.1],[.55,-.44,.095],[.66,.12,.09],[.02,-.6,.085],[-.68,.12,.085]];
let TODAY=[],CL=[],SPAN=[2007,2026],depthFromCore=false;
function setDepth(d){
 TODAY=(Array.isArray(d.today)?d.today:[]).slice(0,12).map((t,i)=>{const id=String(t.id??t.label??i),s=SLOT_T[i]||[Math.cos(i*2.4)*.42,Math.sin(i*2.4)*.26,.11],f=fam(t.kind);
  return{id,k:f,img:sprFor(t.kind,id),nx:s[0],ny:s[1],sz:f==='face'?Math.min(.105,s[2]):s[2],lab:t.label||'',always:f==='face',work:t.state==='working',form:formOf(t.kind),kind:t.kind,sub:t.sub||'',body:t.body||'',h:0,x:0,y:0,s:0}});
 let ci=0,strip=false;
 CL=(Array.isArray(d.clusters)?d.clusters:[]).slice(0,10).map((c,i)=>{const f=fam(c.kind),isStrip=f==='photo'&&!strip;if(isStrip)strip=true;
  const s=isStrip?[-.04,.6,0]:(SLOT_C[ci++]||[Math.cos(i*2.1)*.5,Math.sin(i*2.1)*.4,.08]),n=Math.round(c.size||Math.sqrt(c.count||100)*1.6);
  return{id:String(c.id??c.name??i),nm:c.name||String(c.id??''),cnt:c.count!=null?Number(c.count).toLocaleString('en-US'):'',nx:s[0],ny:s[1],n:clamp(n,12,isStrip?260:120),kind:f,sig:s[2]||.085,strip:isStrip,hh:0}});
 if(Array.isArray(d.span)&&d.span.length===2)SPAN=d.span.map(String);else SPAN=['',''];
 if(W){buildField();buildGalaxy()}
}
setDepth(SAMPLE);SPAN=['2007','now'];
let DOTS=[];const NEWD=[];
function clPos(cl){return[W/2+cl.nx*W*.38,H/2+cl.ny*H*.36]}
function buildField(){DOTS=[];const r=rng(42);
 CL.forEach(cl=>{const[cx,cy]=clPos(cl);
  for(let i=0;i<cl.n;i++){let x,y;
   if(cl.strip){const t=i/cl.n;x=W/2+(t-.5)*Math.min(W*.66,U*1.15)+gauss(r)*U*.012;y=cy+Math.sin(t*Math.PI)*-U*.05+gauss(r)*U*.022}
   else{x=cx+gauss(r)*U*cl.sig;y=cy+gauss(r)*U*cl.sig*.8}
   DOTS.push({x,y,r:.7+r()*r()*1.6,a:.3+r()*.55,kind:cl.kind,v:(r()*8)|0,core:r()<(cl.strip?.04:.07),f:.4+r()*1.6,ph:r()*7,h:0})}});
 for(let i=0;i<90;i++)DOTS.push({x:r()*W,y:r()*H,r:.5+r()*.6,a:.1+r()*.2,kind:'note',v:(r()*8)|0,core:false,f:.5+r(),ph:r()*7,h:0});
}
let G=document.createElement('canvas'),GS=0,GR=0;const NOWA=3.4*Math.PI;
function buildGalaxy(){GS=Math.min(1600,Math.ceil(Math.hypot(W,H)));G.width=G.height=GS;const g=G.getContext('2d'),r=rng(7);GR=GS*.46;
 const cg=g.createRadialGradient(GS/2,GS/2,0,GS/2,GS/2,GR*.5);cg.addColorStop(0,'rgba(190,205,235,.1)');cg.addColorStop(1,'rgba(190,205,235,0)');g.fillStyle=cg;g.fillRect(0,0,GS,GS);
 for(let i=0;i<7500;i++){const t=Math.pow(r(),.65),arm=i%3,ang=t*NOWA+arm*2.094+gauss(r)*.2*(1.25-t),rad=(.03+.97*t)*GR+gauss(r)*GR*.035;
  const x=GS/2+Math.cos(ang)*rad,y=GS/2+Math.sin(ang)*rad,sz=.5+r()*r()*1.8;
  g.globalAlpha=Math.min(1,(.12+.7*r()*r())*(.45+.55*t));g.fillStyle=`hsl(${205+r()*25},${20+r()*20}%,${78+r()*18}%)`;g.fillRect(x,y,sz,sz)}
 g.globalAlpha=1;for(let i=0;i<34;i++){const t=.15+r()*.83,ang=t*NOWA+((i%3)*2.094),rad=t*GR,x=GS/2+Math.cos(ang)*rad,y=GS/2+Math.sin(ang)*rad,R=4+r()*10;
  const rg=g.createRadialGradient(x,y,0,x,y,R);rg.addColorStop(0,'rgba(230,238,250,.22)');rg.addColorStop(1,'rgba(230,238,250,0)');g.fillStyle=rg;g.fillRect(x-R,y-R,R*2,R*2)}}

function resize(){DPR=Math.min(2,devicePixelRatio||1);W=innerWidth;H=innerHeight;U=Math.min(W,H);
 for(const c of [sc,Lc[1],Lc[2],Lc[3]]){c.width=Math.round(W*DPR);c.height=Math.round(H*DPR)}
 buildField();buildGalaxy();snapPose();snapD()}

/* ---------------- animated values */
const V={};
function T(k,t,r){const o=V[k]||(V[k]={v:0,t:0,r:3});o.t=t;if(r)o.r=r}
function S(k,val){const o=V[k]||(V[k]={v:0,t:0,r:3});o.v=o.t=val}
const v=k=>V[k]?V[k].v:0;
function stepV(dt){for(const k in V){const o=V[k];o.v+=(o.t-o.v)*(1-Math.exp(-o.r*dt));if(Math.abs(o.t-o.v)<1e-4)o.v=o.t}}
const rate=(ks,r)=>ks.forEach(k=>{if(!V[k])S(k,0);V[k].r=r});
rate(['rx','ry','rr','dx','dy','ds','dr'],2.4);

/* ---------------- scene model: items keyed by thing id, diffed on every scene */
const items=new Map();
let cur={caption:null,status:null,things:[],edges:[],choices:[]};
// the hand: gestures → hand patches, applied here in the same frame (src/touch.js, docs/interaction.md)
const TK=window.TouchKernel||null;
let mode='none',knock=false,choicePending=false,choiceSig='',lastChoice=null,packet=null,settleT=0,capText=null;
let flow={L:1,fwd:[],back:[]};
const STATES=['idle','working','needs','done'];
const roleOf=k=>k==='person'||k==='face'?'person':k==='view'?'view':k==='node'?'node':k==='variant'?'variant':k==='plan'?'plan':'thing';
function list(role,withGone){const a=[];for(const it of items.values())if(it.role===role&&(withGone||!it.gone))a.push(it);return a}
const mainP=()=>{for(const it of items.values())if(it.role==='person'&&(!it.gone||it.al>.003))return it;return null};
// pictogram for a flow node: the Scene's `icon` if we know it, else guessed from its words
const ICONS={calendar:0,clock:0,schedule:0,trigger:0,server:1,cloud:1,code:1,machine:1,video:2,zoom:2,camera:2,link:3,web:3,url:3,send:3,ring:4,file:4,dot:4,message:5,mail:5,chat:5};
const CICONS={yes:'yes',ok:'yes',accept:'yes',no:'no',decline:'no',talk:'talk',voice:'talk',next:'dot',go:'dot',more:'dot'};
function iconOf(t){const k=String(t.icon||'').toLowerCase();if(k in ICONS)return ICONS[k];const s=(t.id+' '+t.label).toLowerCase();
 return /trigger|calendar|schedule|cron|when|time/.test(s)?0:/server|host|service|machine|db|backend|daemon/.test(s)?1:/zoom|video|meet|call|camera/.test(s)?2:/link|url|send|reply|share|deliver/.test(s)?3:/message|chat|mail|whatsapp|telegram|sms/.test(s)?5:4}
// the form a thing is drawn in: a node's form comes from its icon (a server box, a calendar page…), anything else from its kind
const NODEFORM=['calendar','server','video','web',null,'message'];
function formFor(t,role,icon){if(!FM||role==='variant'||role==='plan')return null;if(role==='node')return formOf(String(t.icon||'').toLowerCase())||NODEFORM[icon]||null;return formOf(t.kind)}
function choiceIcon(c){const k=String(c.icon||'').toLowerCase();if(k in CICONS)return CICONS[k];const s=(c.id+' '+c.label).toLowerCase();
 return /decline|^no\b|cancel|reject|skip|not now|dismiss/.test(s)?'no':/talk|voice|discuss|speak|say/.test(s)?'talk':/accept|yes|ok|approve|confirm|allow|do it|go/.test(s)?'yes':'dot'}

function applyScene(s0){
 const s={caption:s0.caption||null,status:s0.status||null,things:Array.isArray(s0.things)?s0.things:[],edges:Array.isArray(s0.edges)?s0.edges:[],choices:Array.isArray(s0.choices)?s0.choices.filter(c=>c&&c.id!=null):[]};
 if(s0.focus)s.focus=String(s0.focus);
 const now=tnow(),prevMode=mode,ids=new Set(),hadNodes=list('node').length>0;
 let personSeen=false,vk=0;const nv=s.things.filter(t=>t&&t.kind==='variant').length;
 for(const t of s.things){if(!t||t.id==null)continue;const id=String(t.id);if(ids.has(id))continue;ids.add(id);
  let role=roleOf(t.kind);if(role==='person'){if(personSeen)role='thing';personSeen=true}
  const st=STATES.includes(t.state)?t.state:'idle';let it=items.get(id);
  if(it&&it.gone&&it.role!==role){items.delete(id);it=null}
  if(!it){it={id,role,state:st,w:0,am:0,d:0,flash:0,al:0,alt:1,lx:0,ky:0,x:0,y:0,sz:0,h:0,bd:0,rp:0,replied:st==='done'&&role==='person',fresh:true,hold:0};items.set(id,it);
   logS(`[scene] + ${id}  ${t.kind||'thing'} · ${st}`)}
  else{it.fresh=false;
   if(it.state!==st){logS(`[scene] ${id}  ${it.state} → ${st}`);if(st==='done')it.flash=1;
    if(role==='person'){if(st==='done'){if(hadNodes)packet={t0:now,P:it};else it.replied=true}else it.replied=false}}}
  if(it.gone){it.fresh=true}
  Object.assign(it,{gone:false,alt:1,hold:0,role,state:st,kind:String(t.kind||'thing'),label:String(t.label??''),sub:t.sub==null?'':String(t.sub),body:t.body==null?'':String(t.body),size:Array.isArray(t.size)&&t.size.length===2?t.size.map(Number):null,
   at:Array.isArray(t.at)&&t.at.length===2?t.at.map(Number):null,z:typeof t.z==='number'?clamp(t.z,-3,2):0,on:t.on?String(t.on):null});
  {const was=!!it.open;it.open=!!t.open;if(it.open&&!was&&(it.body||it.sub)&&!(FM&&it.form==='photo'&&FM.isImgSrc(it.body))&&it.role!=='view')showQuote(it,true);else if(!it.open&&was&&qIt===it)hideQuote()}
  it.icon=iconOf(t);it.form=formFor(t,role,it.icon);it.hum=/24\/7|always[ -]on|keeps running/i.test(it.label+' '+it.sub);if(role==='variant'){it.vk=vk++;it.vn=nv}}
 const removed=[];
 for(const it of items.values())if(!ids.has(it.id)&&!it.gone){it.gone=true;it.alt=0;removed.push(it);logS(`[scene] − ${it.id}`)}
 cur=s;
 const nodes=list('node'),rn=removed.filter(i=>i.role==='node');
 if(!nodes.length&&rn.length&&rn.every(n=>n.state==='done')){
  // a finished piece of work leaves the scene: it files itself into the field
  settleT=now;T('settle',1,1.25);rate(['rx','ry','rr'],1.25);
  for(const it of removed)if(it.role==='node'||it.role==='person'||it.role==='plan')it.hold=now+2.2;
  setTimeout(addDot,2600);
 }else if(nodes.length){for(const it of [...items.values()])if(it.gone&&it.role==='node')items.delete(it.id);if(settleT||v('settle')){settleT=0;S('settle',0)}}
 layoutFlow();
 knock=s.things.length===1&&s.things[0].state==='needs'&&!s.choices.length;
 mode=list('variant').length?'variants':nodes.length?(nodes.some(n=>n.state!=='idle')?'project':'sketch'):'none';
 // a picked variant grows into the real thing
 if(prevMode==='variants'&&(mode==='project'||mode==='sketch')){const vi=lastChoice&&items.get(lastChoice);
  if(vi&&vi.role==='variant'){const p=varPose(vi);S('dx',p[0]);S('dy',p[1]);S('ds',p[2]);S('dr',p[3]);S('dA',vi.al);vi.al=0;S('solid',0)}}
 if(mode==='project'&&prevMode!=='project')rate(['dx','dy','ds','dr'],1.8);else if(mode==='sketch')rate(['dx','dy','ds','dr'],2.4);
 if(mode!=='project'&&prevMode==='project'&&mode!=='none')S('solid',0);
 const P=mainP();if(P&&P.fresh){const a=rPose(rPoseName());S('rx',a[0]);S('ry',a[1]);S('rr',a[2]);rate(['rx','ry','rr'],2.1)}
 if(prevMode==='variants'&&mode==='project')rate(['rx','ry','rr'],2);
 const sig=s.choices.map(c=>c.id+'\u0000'+c.label).join('|');if(sig!==choiceSig){choiceSig=sig;S('dec',0);S('appr',0)}
 choicePending=false;
 if(s.caption!==capText){capText=s.caption;caption(s.caption||'',true)}
 renderStatus(s.status);
 T('sceneOn',(s.things.length||s.choices.length||s.status)?1:0,1.5);
 T('glow',knock?1:0,knock?1.1:1.2);
 if(!s.things.length&&!s.choices.length)hideQuote();
}

function layoutFlow(){const ns=list('node'),has=new Set(ns.map(n=>n.id));
 const E=cur.edges.filter(e=>Array.isArray(e)&&has.has(String(e[0]))&&has.has(String(e[1]))&&String(e[0])!==String(e[1])).map(e=>[String(e[0]),String(e[1])]);
 const out=new Map(ns.map(n=>[n.id,[]]));E.forEach(([a,b])=>out.get(a).push(b));
 const mark=new Map(),back=new Set(),K=(a,b)=>a+'\u0000'+b;
 const dfs=u=>{mark.set(u,1);for(const w of out.get(u)){if(mark.get(w)===1)back.add(K(u,w));else if(!mark.get(w))dfs(w)}mark.set(u,2)};
 const inc=new Set(E.map(e=>e[1]));ns.forEach(n=>{if(!inc.has(n.id)&&!mark.get(n.id))dfs(n.id)});ns.forEach(n=>{if(!mark.get(n.id))dfs(n.id)});
 const fwd=E.filter(([a,b])=>!back.has(K(a,b))),layer=new Map(ns.map(n=>[n.id,0]));
 for(let k=0;k<ns.length;k++)for(const[a,b]of fwd)if(layer.get(b)<layer.get(a)+1)layer.set(b,layer.get(a)+1);
 // nodes with no edges at all line up after the chain instead of stacking
 let L=0;ns.forEach(n=>{if(fwd.some(e=>e[0]===n.id||e[1]===n.id))L=Math.max(L,layer.get(n.id)+1)});
 ns.forEach(n=>{if(!E.some(e=>e[0]===n.id||e[1]===n.id))layer.set(n.id,L++)});L=Math.max(1,L);
 const per=new Map();ns.forEach(n=>{const l=layer.get(n.id),k=per.get(l)||0;per.set(l,k+1);n.li=l;n.ki=k});
 ns.forEach(n=>{n.tx=n.li-(L-1)/2;n.ty=n.ki-(per.get(n.li)-1)/2;if(n.fresh){n.lx=n.tx;n.ky=n.ty}});
 flow={L,fwd,back:[...back].map(s=>s.split('\u0000'))}}
const stScale=()=>flow.L>1?Math.min(1.5,3/(flow.L-1)):1;

/* ---------------- the hand's pose: where a thing is shown after the owner's hand.
   Natural place (from the layout) → at (put there) / on (stacked) / drag (in the hand); distance z
   (+ focus, + open, + a pinch in progress) → size and haze (blur only on views, where the GPU does it;
   canvas blur is too slow in software rendering, and blur alone is a weak depth cue anyway). Positions ease like a body with
   weight; a thrown thing slides out with friction (rate 1/τ: the exponential has the release speed). */
let lastDt=.016;
function handPose(it,nx,ny,nr,dt){
 const f=cur.focus,z=(it.z||0)+(f?(f===it.id?.75:-.55):0)+(it.open&&it.role!=='person'?.3:0)+(it.pz||0);
 let tx=nx,ty=ny,rate=7,anch=false;
 if(it.drag){tx=it.drag.x;ty=it.drag.y;rate=30;anch=true}
 else if(it.on){const b=items.get(it.on);if(b&&!b.gone&&b.sx!=null){tx=b.sx+U*.018;ty=b.sy-U*.018;anch=true;rate=9}}
 else if(it.at){tx=it.at[0]*W;ty=it.at[1]*H;anch=true;rate=it.slide||7}
 if(it.hx==null||(!anch&&!it.hret)){it.hx=nx;it.hy=ny}
 if(anch)it.hret=true;
 const k=1-Math.exp(-rate*dt);it.hx+=(tx-it.hx)*k;it.hy+=(ty-it.hy)*k;
 if(!anch&&it.hret&&Math.hypot(tx-it.hx,ty-it.hy)<.5)it.hret=false;
 if(it.hz==null)it.hz=z;it.hz+=(z-it.hz)*(1-Math.exp(-(it.pz?30:6)*dt));if(Math.abs(z-it.hz)<1e-3)it.hz=z;
 const sc=Math.pow(2,it.hz*.42),al=it.hz<0?clamp(1+it.hz*.28,.12,1):1,bl=it.hz<0?-it.hz*1.4:0;
 it.sx=it.hx;it.sy=it.hy;it.sr=nr*sc;return{x:it.hx,y:it.hy,k:sc,a:al,b:bl}}
function withHand(c,it,dt,draw){const p=handPose(it,it.x,it.y,it.sz,dt),o=[it.x,it.y,it.sz];it.x=p.x;it.y=p.y;it.sz=it.sz*p.k;it.hf=p.a;
 try{draw()}finally{it.x=o[0];it.y=o[1];it.sz=o[2];it.hf=1}}

/* ---------------- poses (responsive) */
function settlePt(){const cl=CL.find(c=>c.kind==='face')||CL[0];if(!cl)return[W/2,H/2];const p=clPos(cl);return[p[0]+U*.05,p[1]+U*.03]}
function rPoseName(){if(settleT&&v('settle')>.01)return'settle';if(knock)return'edge';if(mode==='variants'||mode==='project')return'corner';if(mode==='sketch')return'center';if(list('thing').some(t=>!t.anc))return'corner';return'solo'}
function rPose(n){
 if(n==='edge')return[W-U*.05,H/2,U*.03];
 if(n==='corner')return[Math.max(W/2-U*.44,U*.06+10),H/2-U*.25,U*.042];
 if(n==='settle'){const p=settlePt();return[p[0]-U*.025,p[1]-U*.01,U*.004]}
 if(n==='solo')return[W/2,H/2-U*.04,U*.07];
 return[W/2-U*.25,H/2,U*.06]}
function dPose(n){const k=stScale();
 if(n==='project')return[W/2,H/2+U*.04,Math.min(U*.2,W*.21)*k,U*.045];
 return[W/2+U*.08,H/2,U*.105*k,U*.022]}
function varPose(it){const n=Math.max(1,it.vn||1),sp=Math.min(U*.48,W*.92/n);return[W/2+((it.vk||0)-(n-1)/2)*sp,H/2+U*.02,U*.07*stScale()*(n>2?.8:1),U*.017]}
function applyPoses(){const a=rPose(rPoseName());T('rx',a[0]);T('ry',a[1]);T('rr',a[2]);const b=dPose(mode==='project'?'project':'sketch');
 if(mode!=='variants'&&mode!=='none'){T('dx',b[0]);T('dy',b[1]);T('ds',b[2]);T('dr',b[3]);T('solid',mode==='project'?1:0,1.1)}}
function snapPose(){const a=rPose(rPoseName());S('rx',a[0]);S('ry',a[1]);S('rr',a[2])}
function snapD(){const b=dPose(mode==='project'?'project':'sketch');S('dx',b[0]);S('dy',b[1]);S('ds',b[2]);S('dr',b[3])}
function nodeAt(n,cx,cy,st,r,settle){const e=io(settle),p=settlePt();return{x:lerp(cx+n.lx*st,p[0],e),y:lerp(cy+n.ky*st*.8,p[1],e),r:lerp(r,1.6,e),st:st*(1-e)}}
function decPos(k,sp){return[W/2+k*sp,H/2+U*.2]}

/* ---------------- caption: the entity's only voice */
const cap=$('cap');let capTok=0,capTm=[],voiceOn=false,vox=null;const SS='speechSynthesis' in window?speechSynthesis:null;
function pickVoice(){if(!SS)return null;const vs=SS.getVoices().filter(x=>/^en/i.test(x.lang));for(const n of['Daniel','Serena','Google UK English Male','Arthur','Samantha','Karen','Moira','Google US English']){const f=vs.find(x=>x.name.indexOf(n)===0);if(f)return f}return vs[0]||null}
if(SS){vox=pickVoice();SS.onvoiceschanged=()=>{vox=pickVoice()}}
function stopVoice(){if(SS)SS.cancel()}
function speak(t){if(!voiceOn||!SS)return;SS.cancel();const u=new SpeechSynthesisUtterance(t.replace(/24\/7/g,'twenty-four seven').replace(/\$(\d+)\/mo(nth)?/g,'$1 dollars a month').replace(/—/g,','));if(vox)u.voice=vox;u.rate=.9;u.pitch=.95;SS.speak(u)}
function caption(s,sticky){const tk=++capTok,was=cap.classList.contains('on');capTm.forEach(clearTimeout);capTm=[];stopVoice();cap.classList.remove('on');if(!s)return;
 capTm.push(setTimeout(()=>{if(tk!==capTok)return;cap.innerHTML='';const ws=s.split(' '),per=voiceOn?240:105;
  ws.forEach((w,i)=>{const sp=document.createElement('span');sp.textContent=w+(i<ws.length-1?' ':'');cap.appendChild(sp);capTm.push(setTimeout(()=>sp.classList.add('in'),i*per))});
  cap.classList.add('on');speak(s);if(!sticky)capTm.push(setTimeout(()=>{if(tk===capTok)cap.classList.remove('on')},ws.length*per+2600+s.length*22))},was?650:0))}

/* ---------------- status: visible only while something is active */
const stat=$('stat');
function renderStatus(s){document.body.classList.toggle('busy',!!s);if(!s){stat.classList.remove('on');return}let act=false;
 const h=String(s).split(/\s*·\s*/).filter(Boolean).map(p=>{const e=esc(p);if(/needs? you|waiting for you/i.test(p))return'<em>'+e+'</em>';
  if(/working|reading|sending|listening|building|thinking|searching|writing|watching/i.test(p)){act=true;return'<b>'+e+'</b>'}return e}).join(' · ');
 stat.innerHTML=(act?'<i></i>':'')+h;stat.classList.add('on')}

/* ---------------- quote bubble: a person's words, on touch */
const quote=$('quote');let quoteOn=false,quoteTm=0;
let qIt=null,lastG=null;
function showQuote(P,sticky){const q=P&&(P.body||P.sub);if(!q)return;qIt=P;quote.textContent=q;quoteOn=true;quote.classList.add('on');clearTimeout(quoteTm);if(!sticky)quoteTm=setTimeout(hideQuote,4800)}
function hideQuote(){quoteOn=false;quote.classList.remove('on')}
function updateQuote(){if(!quoteOn&&!quote.classList.contains('on'))return;const p=qIt&&qIt!==mainP()&&posOf(qIt,lastG),x=p?p.x:v('rx'),y=p?p.y:v('ry'),r=p?p.r:v('rr');
 const qw=quote.offsetWidth,qh=quote.offsetHeight;const L=clamp(x+r*.4,8,W-qw-8),Tp=clamp(y-r*1.05-qh,8,H-qh-8);quote.style.transform=`translate(${L.toFixed(1)}px,${Tp.toFixed(1)}px)`}

/* ---------------- debug layer: raw log + transcripts */
const dbg=$('dbg');const pad=n=>String(n).padStart(2,'0');
function ts(d){d=d?new Date(d):new Date();if(isNaN(d))d=new Date();return pad(d.getHours())+':'+pad(d.getMinutes())+':'+pad(d.getSeconds())+'.'+String(d.getMilliseconds()).padStart(3,'0')}
function log(c,s,time){const e=document.createElement('div');const t=document.createElement('span');t.className='t';t.textContent=ts(time)+'  ';e.appendChild(t);const sp=document.createElement('span');sp.className=c;sp.textContent=s;e.appendChild(sp);dbg.appendChild(e);while(dbg.children.length>220)dbg.firstChild.remove()}
const logS=s=>log('s',s);
const short=v=>{if(typeof v==='string'){const t=v.length>140?v.slice(0,140)+'…':v;return /[\s"]/.test(t)?JSON.stringify(t):t}const j=JSON.stringify(v);return j&&j.length>160?j.slice(0,160)+'…':j};
function logEvent(e){if(!e||typeof e!=='object')return;const k=String(e.kind||'?'),b=e.body;
 const body=b&&typeof b==='object'&&!Array.isArray(b)?Object.entries(b).map(([a,x])=>a+'='+short(x)).join('  '):b==null?'':short(b);
 const c=/^you\./.test(k)?'u':/need|consent|approve/.test(k)?'n':/^message\.|whatsapp|telegram|mail/.test(k+' '+(e.source||''))?'m':/pulse/.test(k)?'t':/^(agent|job|mind)\./.test(k)?'a':'t';
 log(c,`[event] ${k}  ${e.source?e.source+'  ':''}${body}`,e.time)}
function logTr(l){if(!l||typeof l!=='object')return;const c=l.content,txt=typeof c==='string'?c:short(c);
 log(l.type==='done'?'t':'a',`[agent:${l.agent||'?'}]${' '.repeat(Math.max(1,8-String(l.agent||'?').length))}${l.type&&l.type!=='text'?l.type+'  ':''}${txt}`,l.time)}

/* ---------------- link to the core */
const params=new URLSearchParams(location.search);
const WSURL=params.get('ws')||window.ENTITY_WS||(()=>{try{return localStorage.getItem('entity.ws')}catch(_){return null}})()||'ws://127.0.0.1:7878';
const linkB=$('link');let ws=null,retry=0;
function connect(){try{ws=new WebSocket(WSURL)}catch(_){return reconnect()}
 ws.onopen=()=>{retry=0;linkB.classList.add('on');linkB.title='connected · '+WSURL;log('u','[link]  connected '+WSURL)};
 ws.onmessage=e=>{String(e.data).split('\n').forEach(line=>{if(!line.trim())return;let m;try{m=JSON.parse(line)}catch(_){log('n','[link]  not json: '+line.slice(0,80));return}handle(m)})};
 ws.onclose=()=>{if(linkB.classList.contains('on'))log('t','[link]  closed · retrying');linkB.classList.remove('on');linkB.title='not connected · '+WSURL;reconnect()};
 ws.onerror=()=>{}}
function reconnect(){setTimeout(connect,Math.min(5000,400*2**retry++))}
function handle(m){try{if(m.scene){const s=TK?TK.keepHand(cur,m.scene):m.scene;applyScene(s);if(hk)hk.scene(s)}if(m.patch)applyPatch(m.patch);if(m.event)logEvent(m.event);if(m.transcript)logTr(m.transcript);if(m.depth){depthFromCore=true;setDepth(m.depth)}}catch(err){log('n','[shell] '+err.message);console.error(err)}}
function send(o){const s=JSON.stringify(o);log('u','[you]   '+s);if(ws&&ws.readyState===1)ws.send(s);else log('n','[link]  not connected, dropped')}
function choose(id){if(choicePending)return;choicePending=true;lastChoice=id;T('dec',0,4);T('appr',0,4);send({choice:{id}})}
function touch(id){send({touch:{thing:id}})}
// the kernel: every gesture on a thing → one hand patch, applied now, logged, sent, undoable (src/touch.js)
const HT=[];let htPending=[];
const rec=TK?TK.recognizer({W:innerWidth,H:innerHeight}):null;
const hk=TK?TK.kernel({scene:()=>cur,send,log:s=>log('u',s),W:()=>W,H:()=>H,
 apply:(p,g)=>{for(const tp of p.things||[]){const it=items.get(String(tp.id));if(it)it.slide=g==='throw'||g==='flick-away'?1000/rec.opt.tau:0}applyPatch(p)}}):null;
let hp_=null;
function hitThingEx(x,y,ex){for(let i=hits.length-1;i>=0;i--){const h=hits[i];if(!h.id.startsWith('t:')||h.id==='t:'+ex)continue;if(Math.hypot(x-h.x,y-h.y)<=h.r)return h.id.slice(2)}return null}
function handDown(id,x,y,t,inside){const it=items.get(id);if(!it||!rec)return false;rec.opt.W=W;rec.opt.H=H;rec.down({x,y,t,id,stacked:!!it.on});hp_={id,inside:!!inside};return true}
function handMove(x,y,t){const e=rec.move({x,y,t});if(e&&e.type==='drag-move'){const it=items.get(e.id);if(it&&(!hp_.inside||TK.affords(it,'drag',true))){if(!it.drag)it.drag={};it.drag.x=x;it.drag.y=y;stamp('drag-move',e.id,t)}}}
function handUp(x,y,t){const id=hp_.id,inside=hp_.inside;hp_=null;const it=items.get(id);const g=rec.up({x,y,t,over:hitThingEx(x,y,id)});if(it)it.drag=null;if(g)doGesture(g,t,inside)}
function doGesture(g,t,inside){const it=items.get(String(g.id));if(it)it.pz=0;if(!it||!hk||g.gesture==='cancel')return;if(inside&&!TK.affords(it,g.gesture,true))return;
 const r=hk.gesture(g);if(r)stamp(g.gesture,g.id,t);if(g.gesture==='tap'&&!r)touch(String(g.id))}
// timing: input event → transform applied → first frame drawn with it (window.entity.touchLog)
function stamp(gesture,id,t){if(gesture==='drag-move'&&htPending.some(h=>h.gesture==='drag-move'))return;htPending.push({gesture,id:String(id),input:t,applied:performance.now(),frames:0})}

/* ---------------- input */
let D=0,Dt=0,lastWheel=0,lastInput=performance.now(),drag=false,pd=null,mx=-9999,my=-9999,pmx=0,pmy=0,hover=null;const hits=[],RIP=[];
const l1t={px:0,py:0,s:1};
function rip(x,y){RIP.push({x,y,t:tnow()})}
addEventListener('wheel',e=>{e.preventDefault();
 if(e.ctrlKey&&rec&&Math.round(D)===0){const id=hitThingEx(e.clientX,e.clientY,null),it=id&&items.get(id);
  if(it){const m=rec.pinch({id,dz:-e.deltaY*.03,t:e.timeStamp,pile:TK.pileOf(cur,id).length>0,x:e.clientX,y:e.clientY});it.pz=m.dz*.5;stamp('pinch-move',id,e.timeStamp);return}}
 lastWheel=lastInput=performance.now();
 if(e.ctrlKey)Dt=clamp(Dt-e.deltaY*.012,0,3);else Dt=clamp(Dt+e.deltaY*(e.deltaMode?0.08:.0024),0,3)},{passive:false});
function hitAt(x,y){for(let i=hits.length-1;i>=0;i--){const h=hits[i];if(Math.hypot(x-h.x,y-h.y)<=h.r)return h.id}return null}
sc.addEventListener('pointerdown',e=>{const id=hitAt(e.clientX,e.clientY);try{sc.setPointerCapture(e.pointerId)}catch(_){}
 if(id&&id.startsWith('t:')&&handDown(id.slice(2),e.clientX,e.clientY,e.timeStamp,false)){pd=null;return}
 pd={x:e.clientX,y:e.clientY,D0:Dt,id,moved:false}});
// a press that started on a view's grip is followed here (the grip has the pointer capture)
addEventListener('pointermove',e=>{if(hp_&&!hp_.inside&&e.target!==sc)handMove(e.clientX,e.clientY,e.timeStamp)});
addEventListener('pointerup',e=>{if(hp_&&!hp_.inside&&e.target!==sc)handUp(e.clientX,e.clientY,e.timeStamp)});
sc.addEventListener('pointermove',e=>{mx=e.clientX;my=e.clientY;
 if(hp_&&!hp_.inside){handMove(e.clientX,e.clientY,e.timeStamp);hover=null;sc.style.cursor='grabbing';return}
 if(pd){const dy=e.clientY-pd.y;if(!pd.moved&&Math.abs(dy)>8&&Math.abs(dy)>Math.abs(e.clientX-pd.x)){pd.moved=true;drag=true}
  if(drag){Dt=clamp(pd.D0-dy/(H*.28),0,3);lastInput=performance.now()}}
 hover=drag?null:hitAt(mx,my);if(!hover&&!drag&&Math.round(D)===1&&todayAt(mx,my))hover='today';sc.style.cursor=hover?'pointer':drag?'grabbing':'default'});
sc.addEventListener('pointerup',e=>{if(hp_&&!hp_.inside){handUp(e.clientX,e.clientY,e.timeStamp);return}if(!pd)return;if(drag){drag=false;Dt=0}else if(!pd.moved){const id=hitAt(e.clientX,e.clientY);
 if(id&&id===pd.id){rip(e.clientX,e.clientY);click(id)}else{const t=Math.round(D)===1&&todayAt(e.clientX,e.clientY);if(t){rip(e.clientX,e.clientY);touch(t.id)}else if(quoteOn)hideQuote()}}pd=null});
sc.addEventListener('pointercancel',()=>{drag=false;pd=null;Dt=0;if(hp_){rec.cancel();const it=items.get(hp_.id);if(it)it.drag=null;hp_=null}});
sc.addEventListener('pointerleave',()=>{if(!pd){mx=my=-9999;hover=null}});
function todayAt(x,y){const lx=(x-W/2-l1t.px)/l1t.s+W/2,ly=(y-H/2-l1t.py)/l1t.s+H/2;for(const it of TODAY)if(Math.abs(lx-it.x)<it.s/2&&Math.abs(ly-it.y)<it.s/2)return it;return null}
function click(id){
 if(id==='point'){touch('point');return}
 if(id.startsWith('c:')){choose(id.slice(2));return}
 if(id.startsWith('t:'))touch(id.slice(2))}
// typing on the screen opens a quiet field; Enter sends {"said": text}
const said=$('said');let dTm=0;
function openSaid(ch){said.value=ch||'';said.classList.add('on');document.body.classList.add('typing');said.focus();said.setSelectionRange(said.value.length,said.value.length)}
function closeSaid(){clearTimeout(dTm);said.classList.remove('on');document.body.classList.remove('typing');said.blur();said.value=''}
said.addEventListener('keydown',e=>{e.stopPropagation();if(e.key==='Enter'){const t=said.value.trim();if(t)send({said:t});closeSaid()}else if(e.key==='Escape')closeSaid()});
said.addEventListener('input',()=>{clearTimeout(dTm);if(!said.value)closeSaid()});
said.addEventListener('blur',()=>{if(!said.value.trim())closeSaid()});
const toggleDebug=()=>document.body.classList.toggle('debug');
addEventListener('keydown',e=>{
 if((e.metaKey||e.ctrlKey)&&!e.shiftKey&&(e.key==='z'||e.key==='Z')&&e.target!==said&&hk){e.preventDefault();const u=hk.undo();if(u)stamp('undo',u.patch.things?.[0]?.id||'',e.timeStamp);return}
 if(e.metaKey||e.ctrlKey||e.altKey||e.target===said)return;const k=e.key;lastInput=performance.now();
 if(k===' '){e.preventDefault();if(!cur.things.length&&!cur.choices.length){const r=hitAt(W/2,H/2);if(r==='point')rip(W/2,H/2);touch('point')}}
 else if(k==='+'||k==='='||k==='ArrowUp'){e.preventDefault();Dt=Math.min(3,Math.round(Dt)+1)}
 else if(k==='-'||k==='_'||k==='ArrowDown'){e.preventDefault();Dt=Math.max(0,Math.round(Dt)-1)}
 else if(k==='Escape'){Dt=0;hideQuote();if(document.body.classList.contains('debug'))toggleDebug()}
 else if(k.length===1&&/\S/.test(k)){e.preventDefault();openSaid(k);
  // a lone "d" (nothing typed after it) toggles the debug layer instead
  if(k==='d'||k==='D')dTm=setTimeout(()=>{if(said.value===k){closeSaid();toggleDebug()}},380)}});
$('opt').onclick=toggleDebug;
$('spk').onclick=()=>{voiceOn=!voiceOn;$('spk').classList.toggle('on',voiceOn);if(voiceOn){if(SS&&!vox)vox=pickVoice();if(cap.classList.contains('on'))speak(cap.textContent)}else stopVoice()};
const DEPTHCAP=['','Today. The things you touched.','Everything you have, grouped by meaning.','Your whole life, '+(SAMPLE.span[0])+' to now.'];let lvl=0,lvlTm=0;
setTimeout(()=>$('hint').classList.add('gone'),6500);
addEventListener('resize',resize);

/* ---------------- drawing helpers */
const CI=[150,162,178],CW=[95,214,201],CA=[255,179,71],CD=[246,249,252];
function mixCol(n){const i=Math.max(0,1-n.w-n.am-n.d),t=i+n.w+n.am+n.d||1;return[0,1,2].map(j=>Math.round((CI[j]*i+CW[j]*n.w+CA[j]*n.am+CD[j]*n.d)/t))}
const rgba=(c,a)=>`rgba(${c[0]},${c[1]},${c[2]},${clamp(a).toFixed(3)})`;
function glow(c,x,y,R,col,a){if(a<.003||R<.5)return;const g=c.createRadialGradient(x,y,0,x,y,R);g.addColorStop(0,rgba(col,a));g.addColorStop(.4,rgba(col,a*.35));g.addColorStop(1,rgba(col,0));c.fillStyle=g;c.fillRect(x-R,y-R,R*2,R*2)}
function icon(c,i,x,y,s,col,lw,now,work){if(s<3.5)return;c.strokeStyle=col;c.fillStyle=col;c.lineWidth=lw;c.lineCap=c.lineJoin='round';
 if(i===0){rrect(c,x-s*.7,y-s*.5,s*1.4,s*1.2,s*.2);c.stroke();c.beginPath();c.moveTo(x-s*.7,y-s*.12);c.lineTo(x+s*.7,y-s*.12);c.moveTo(x-s*.35,y-s*.72);c.lineTo(x-s*.35,y-s*.38);c.moveTo(x+s*.35,y-s*.72);c.lineTo(x+s*.35,y-s*.38);c.stroke();
  for(let a=0;a<3;a++)for(let b=0;b<2;b++){c.beginPath();c.arc(x-s*.38+a*s*.38,y+s*.17+b*s*.27,lw*.7,0,7);c.fill()}}
 else if(i===1){for(const k of[0,1]){rrect(c,x-s*.72,y-s*.62+k*s*.67,s*1.44,s*.55,s*.12);c.stroke();c.beginPath();c.arc(x+s*.42,y-s*.345+k*s*.67,lw*.9,0,7);
   if(work&&((now*4+k)|0)%2===0){c.save();c.fillStyle=rgba(CW,1);c.fill();c.restore()}else c.fill()}}
 else if(i===2){rrect(c,x-s*.78,y-s*.45,s*1.02,s*.9,s*.2);c.stroke();c.beginPath();c.moveTo(x+s*.3,y-s*.12);c.lineTo(x+s*.78,y-s*.42);c.lineTo(x+s*.78,y+s*.42);c.lineTo(x+s*.3,y+s*.12);c.closePath();c.stroke()}
 else if(i===3){c.save();c.translate(x,y);c.rotate(-Math.PI/4);rrect(c,-s*.88,-s*.28,s*.98,s*.56,s*.28);c.stroke();rrect(c,-s*.1,-s*.28,s*.98,s*.56,s*.28);c.stroke();c.restore()}
 else if(i===5){rrect(c,x-s*.75,y-s*.55,s*1.5,s*.95,s*.3);c.stroke();c.beginPath();c.moveTo(x-s*.35,y+s*.4);c.lineTo(x-s*.5,y+s*.72);c.lineTo(x-s*.05,y+s*.4);c.stroke()}
 else{c.beginPath();c.arc(x,y,s*.55,0,7);c.stroke();c.beginPath();c.arc(x,y,s*.16,0,7);c.fill()}}
function hostGlyph(c,x,y,s,kind,a){c.strokeStyle=`rgba(220,230,240,${a})`;c.fillStyle=c.strokeStyle;c.lineWidth=1.3;
 if(kind==='cloud'){c.beginPath();c.arc(x-s*.22,y+s*.08,s*.24,Math.PI*.5,Math.PI*1.5);c.arc(x+s*.02,y-s*.12,s*.3,Math.PI*1.1,Math.PI*1.95);c.arc(x+s*.28,y+s*.1,s*.2,Math.PI*1.5,Math.PI*.5);c.closePath();c.stroke()}
 else{rrect(c,x-s*.35,y-s*.5,s*.7,s,s*.12);c.stroke();c.beginPath();c.arc(x,y-s*.25,s*.07,0,7);c.fill();c.beginPath();c.moveTo(x-s*.18,y+s*.2);c.lineTo(x+s*.18,y+s*.2);c.stroke()}}
const hostOf=s=>/cloud|vps|remote|aws|server farm/i.test(s)?'cloud':'desk';
const costOf=s=>/free|\b0\b/i.test(s)?1:(String(s).match(/\$/g)||[]).length?2:0;
function costBar(c,x,y,n,a){for(let k=0;k<3;k++){c.fillStyle=k<n?`rgba(235,242,250,${.75*a})`:`rgba(235,242,250,${.14*a})`;rrect(c,x+k*7,y-2,5.5,4,1.5);c.fill()}}
function chip(c,cx,y,kind,cost,a,word){if(a<.01)return;c.save();c.font=`11px ${FONT}`;const tw=word?c.measureText(word).width:0,bp=FM?22:0,w=bp+12+(word?6+tw:0)+10+20+22;
 c.globalAlpha=a;rrect(c,cx-w/2,y-11,w,22,11);c.fillStyle='rgba(255,255,255,.035)';c.fill();c.strokeStyle='rgba(255,255,255,.1)';c.lineWidth=1;c.stroke();
 let x=cx-w/2+11;if(FM){FM.draw(c,'plan',x+7,y,17,{id:'chip',now:tnow(),alpha:a*.9,halo:false});c.globalAlpha=a;x+=bp}hostGlyph(c,x+6,y,12,kind,.75);x+=12;if(word){x+=6;c.fillStyle='rgba(215,225,236,.7)';c.textAlign='left';c.textBaseline='middle';c.fillText(word,x,y+.5);x+=tw}
 x+=10;costBar(c,x,y,cost,1);c.restore()}
function check(c,x,y,s){c.beginPath();c.moveTo(x-s*.5,y+s*.02);c.lineTo(x-s*.14,y+s*.38);c.lineTo(x+s*.52,y-s*.36);c.stroke()}
function choiceGlyph(c,kind,x,y,s){
 if(kind==='yes')check(c,x,y,s*1.6);else if(kind==='no'){c.beginPath();c.moveTo(x-s*.7,y-s*.7);c.lineTo(x+s*.7,y+s*.7);c.moveTo(x+s*.7,y-s*.7);c.lineTo(x-s*.7,y+s*.7);c.stroke()}
 else if(kind==='talk'){c.beginPath();[.35,.7,1,.6,.3].forEach((h,q)=>{const xx=x+(q-2)*s*.45;c.moveTo(xx,y-h*s*.85);c.lineTo(xx,y+h*s*.85)});c.stroke()}
 else{c.beginPath();c.moveTo(x-s*.55,y);c.lineTo(x+s*.55,y);c.moveTo(x+s*.15,y-s*.42);c.lineTo(x+s*.58,y);c.lineTo(x+s*.15,y+s*.42);c.stroke()}}
// cyan light running round a rectangle: an agent working on this thing
function edgeLight(c,x0,y0,w,hh,now,a){const per=2*(w+hh);c.globalCompositeOperation='lighter';
 for(let j=0;j<7;j++){let d=((now*.22-j*.008)%1+1)%1*per,px,py;if(d<w){px=x0+d;py=y0}else if((d-=w)<hh){px=x0+w;py=y0+d}else if((d-=hh)<w){px=x0+w-d;py=y0+hh}else{d-=w;px=x0;py=y0+hh-d}
  glow(c,px,py,j?4:9,CW,(j?.35*(1-j/7):.9)*a)}c.globalCompositeOperation='source-over'}
// the sprite's visible card, in sprite units, for edge light
const CARD={photo:[8,18,112,92],note:[24,9,80,110],web:[6,18,116,92],diag:[8,8,112,112],phys:[10,14,108,100],place:[8,8,112,112],face:[10,10,108,108]};

/* ---------------- flow diagram (nodes + edges), from the mockup, generalised to any DAG */
function drawDiagram(c,nodes,cx,cy,st,r,settle,alpha,solid,o,now){if(alpha<.003||!nodes.length)return;
 const g=new Map();for(const n of nodes){let q=nodeAt(n,cx,cy,st,r,settle);if(o.main){const hp=handPose(n,q.x,q.y,q.r,lastDt);q={...q,x:hp.x,y:hp.y,r:q.r*hp.k};n.ha=hp.a}g.set(n.id,q)}
 const f0=g.values().next().value,r0=f0.r,st0=f0.st,lw=Math.max(1,r0*.06);
 const dash=solid<.995?[Math.max(3,r0*.3),(1-solid)*Math.max(4,r0*.35)]:[];
 const A=n=>alpha*(o.main?n.al*(n.ha??1):1),allDone=nodes.every(n=>n.state==='done');
 c.save();c.lineCap='round';
 // inputs flow into the roots
 c.setLineDash([2,5]);c.lineWidth=lw;
 const inc=new Set(flow.fwd.map(e=>e[1]));
 for(const n of nodes){if(inc.has(n.id)||n.li!==0)continue;const p=g.get(n.id);c.strokeStyle=`rgba(200,212,226,${.16*A(n)})`;c.beginPath();c.moveTo(p.x-Math.max(st0,r0*3)*.62,p.y);c.lineTo(p.x-r0*1.35,p.y);c.stroke()}
 // loops (back edges): drawn underneath, the "keeps running" return path
 const ld=o.labels&&o.main&&r0>14?r0*1.42+Math.max(11,r0*.3)+2*Math.max(10.5,r0*.22)+22:r0*1.35;const loops=[];
 for(const[a,b]of flow.back){const pa=g.get(a),pb=g.get(b);if(!pa||!pb)continue;const lp=[pa.x,pa.y+ld,pa.x,pa.y+ld+st0*.5,pb.x,pb.y+ld+st0*.5,pb.x,pb.y+ld];loops.push(lp);
  c.strokeStyle=`rgba(200,212,226,${.12*alpha})`;c.beginPath();c.moveTo(lp[0],lp[1]);c.bezierCurveTo(lp[2],lp[3],lp[4],lp[5],lp[6],lp[7]);c.stroke()}
 c.setLineDash(dash);
 for(const[ia,ib]of flow.fwd){const na=items.get(ia),nb=items.get(ib),a=g.get(ia),b=g.get(ib);if(!a||!b)continue;const dx=b.x-a.x,dy=b.y-a.y,L=Math.hypot(dx,dy);if(L<a.r*2.8+4)continue;const ux=dx/L,uy=dy/L;
  const x1=a.x+ux*a.r*1.35,y1=a.y+uy*a.r*1.35,x2=b.x-ux*b.r*1.35,y2=b.y-uy*b.r*1.35;const col=o.main?mixCol({w:nb.w*.6,am:0,d:Math.min(na.d,nb.d)}):CI;
  const ea=Math.min(A(na),A(nb)),fl=FM&&o.main?solid:0;
  if(fl<.995){c.strokeStyle=rgba(col,(.32+.25*solid)*ea*(1-fl));c.lineWidth=lw;c.beginPath();c.moveTo(x1,y1);c.lineTo(x2,y2);c.stroke()}
  // what flows: data as dots moving along the wire (fast and cyan into a working node, a steady trickle once it all runs)
  if(fl>.005){c.setLineDash([]);const busy=nb.w,run=Math.min(na.d,nb.d);
   FM.flow(c,x1,y1,x2,y2,now,{alpha:ea*fl,col,lw,line:.3,gap:Math.max(9,r0*.42),speed:r0*(.5+2.6*busy+.5*run),dot:busy>.3?CW:[226,233,241],dots:.35+.45*Math.max(busy,run),glow:busy>.3,r:Math.max(1.1,lw*1.2)});c.setLineDash(dash)}
  const ah=Math.max(3,a.r*.22);c.setLineDash([]);c.beginPath();c.moveTo(x2-ux*ah-uy*ah*.7,y2-uy*ah+ux*ah*.7);c.lineTo(x2,y2);c.lineTo(x2-ux*ah+uy*ah*.7,y2-uy*ah-ux*ah*.7);c.stroke();c.setLineDash(dash)}
 // heartbeat along the loop once everything is done
 if(o.main&&nodes.every(n=>n.d>.9))for(const lp of loops){const t=(now*.32)%1,mt=1-t,bx=mt*mt*mt*lp[0]+3*mt*mt*t*lp[2]+3*mt*t*t*lp[4]+t*t*t*lp[6],by=mt*mt*mt*lp[1]+3*mt*mt*t*lp[3]+3*mt*t*t*lp[5]+t*t*t*lp[7];
  c.globalCompositeOperation='lighter';glow(c,bx,by,8,CD,.5*alpha);c.globalCompositeOperation='source-over'}
 for(const nn of nodes){const p=g.get(nn.id),n=o.main?nn:{w:0,am:0,d:0,flash:0,state:'idle'},col=mixCol(n),act=n.w+n.am+n.d,al=A(nn);if(al<.003)continue;
  const hl=o.hl||hover==='t:'+nn.id&&o.main;
  c.globalCompositeOperation='lighter';
  const pulse=.75+.25*Math.sin(now*3.2);
  if(!nn.form)glow(c,p.x,p.y,p.r*2.8,col,(.16*n.w+.34*n.am*pulse+.1*n.d)*al);
  if(hl)glow(c,p.x,p.y,p.r*2.4,CD,.08*al);
  if(n.flash>.01){c.setLineDash([]);c.strokeStyle=rgba(CD,n.flash*.55*al);c.lineWidth=1.5;c.beginPath();c.arc(p.x,p.y,p.r*(1.2+(1-n.flash)*1.6),0,7);c.stroke()}
  c.globalCompositeOperation='source-over';
  if(nn.form){
   // the step in its true form: a server box, a calendar page, a meeting screen… (src/forms.js)
   FM.draw(c,nn.form,p.x,p.y,p.r*2.5,{id:nn.id,label:nn.label,sub:nn.sub,body:nn.body,w:n.w,am:n.am,d:n.d,now,alpha:al,ghost:o.main?clamp(1-solid):0,hover:hl?1:0,
    hum:o.main&&n.d>.5&&(nn.hum||allDone)});
  }else{
   c.setLineDash(dash);c.fillStyle=`rgba(5,7,11,${.9*al})`;c.beginPath();c.arc(p.x,p.y,p.r,0,7);c.fill();
   c.strokeStyle=rgba(col,(.5+.45*Math.min(1,act)+(hl?.2:0))*al);c.lineWidth=Math.max(1,p.r*(.06+.04*n.am));c.stroke();c.setLineDash([]);
   icon(c,nn.icon,p.x,p.y,p.r*.5,rgba(col,(.6+.4*Math.min(1,act))*al),Math.max(1,p.r*.055),now,n.w>.5);
   // agents: orbiting light on working nodes
   if(n.w>.02){c.globalCompositeOperation='lighter';for(let k=0;k<3;k++){const a0=now*2.3+k*2.094,R=p.r*1.42;c.strokeStyle=rgba(CW,.55*n.w*al);c.lineWidth=Math.max(1.2,p.r*.05);
     c.beginPath();c.arc(p.x,p.y,R,a0,a0+.75);c.stroke();glow(c,p.x+Math.cos(a0+.75)*R,p.y+Math.sin(a0+.75)*R,6,CW,.9*n.w*al)}c.globalCompositeOperation='source-over'}
  }
  if(o.labels){const la=clamp((p.r-7)/9)*al;if(la>.01){c.textAlign='center';c.textBaseline='top';const fs=Math.max(11,p.r*.3)|0;c.font=`600 ${fs}px ${FONT}`;
   c.fillStyle=rgba(n.am>.3?CA:[226,233,241],(.62+.3*Math.min(1,act))*la);c.fillText(nn.label,p.x,p.y+p.r*1.42);
   const show=o.main&&p.r>14&&nn.sub&&(p.st>=120||nn.state==='needs'||nn.state==='working');
   if(show){let sub=nn.sub;if(nn.state==='done'&&!/^✓/.test(sub))sub='✓ '+sub;const sl=sub.split('\n'),fs2=Math.max(10.5,p.r*.22);
    c.fillStyle=nn.state==='needs'?rgba(CA,.95*la):nn.state==='working'?rgba(CW,.85*la):`rgba(190,203,218,${.6*la})`;
    sl.forEach((t,j)=>{c.font=(nn.state==='needs'&&j===0&&sl.length>1?'600 ':'')+`${fs2}px ${FONT}`;c.fillText(t,p.x,p.y+p.r*1.42+fs+5+j*(fs2+4))})}}}
  if(o.main&&alpha*nn.al>.5)hits.push({id:'t:'+nn.id,x:p.x,y:p.y,r:Math.max(p.r*1.6,18)})}
 c.restore();return g}

/* ---------------- depth layers */
function drawL1(c,now,lx,ly){c.setTransform(DPR,0,0,DPR,0,0);c.clearRect(0,0,W,H);const sp=Math.min(W*.92,U*1.55);
 TODAY.forEach((it,i)=>{const x=W/2+it.nx*sp,y=H/2+it.ny*U*1.45+Math.sin(now*.5+i*1.7)*U*.005,sz=it.sz*U;
  const h=clamp(1-Math.hypot(lx-x,ly-y)/(sz*.85));it.h+=(h-it.h)*.12;const k=1+it.h*.07;it.x=x;it.y=y;it.s=sz*k;
  glow(c,x,y,sz*.95,[200,214,234],.07+.07*it.h);let ty;
  if(it.form){const b=FM.draw(c,it.form,x,y,sz*k*(it.form==='face'?.84:.88),{id:it.id,label:it.lab,sub:it.sub,body:it.body,w:it.work?1:0,now,alpha:.8+.2*it.h,halo:false});ty=b?b.y+b.h/2+6:y+sz*k/2}
  else{c.globalAlpha=.8+.2*it.h;c.drawImage(it.img,x-sz*k/2,y-sz*k/2,sz*k,sz*k);c.globalAlpha=1; ty=y+sz*k/2+(it.k==='face'?6:-SZ*.12*sz/SZ+6);
   if(it.work){const s=sz*k/SZ,cd=CARD[it.k]||CARD.diag;edgeLight(c,x-sz*k/2+cd[0]*s,y-sz*k/2+cd[1]*s,cd[2]*s,cd[3]*s,now,1)}}
  {const la=it.always?.75:it.h;if(la>.03){c.font=`${it.always?600:400} 12px ${FONT}`;c.textAlign='center';c.textBaseline='top';c.fillStyle=`rgba(226,234,243,${.85*la})`;c.fillText(it.lab,x,ty)}}})}
function drawL2(c,now,lx,ly){c.setTransform(DPR,0,0,DPR,0,0);c.clearRect(0,0,W,H);
 c.globalCompositeOperation='lighter';CL.forEach(cl=>{const[x,y]=clPos(cl);glow(c,cl.strip?W/2:x,y,U*(cl.strip?.36:.2),[150,175,215],.045)});c.globalCompositeOperation='source-over';
 c.textAlign='center';c.textBaseline='middle';
 let best=null,bd=1e9;CL.forEach(cl=>{const[x,y]=clPos(cl),cx=cl.strip?W/2:x,dd=cl.strip?(Math.abs(ly-y)<U*.08&&Math.abs(lx-W/2)<Math.min(W*.36,U*.6)?Math.abs(ly-y):1e9):Math.hypot(lx-cx,ly-y);if(dd<U*(cl.sig||.1)*2.3&&dd<bd){bd=dd;best=cl}});
 CL.forEach(cl=>{const[x,y]=clPos(cl);cl.hh+=((cl===best)-cl.hh)*.12;const lx2=cl.strip?W/2:x,ly2=cl.strip?y+U*.1:y-U*cl.sig*1.3;
  c.font=`${cl.hh>.5?600:400} ${Math.max(11,U*.017)+cl.hh*2|0}px ${FONT}`;c.fillStyle=`rgba(214,225,238,${.42+.5*cl.hh})`;c.fillText(cl.hh>.5&&cl.cnt?cl.nm+' · '+cl.cnt:cl.nm,lx2,ly2)});
 const strip=CL.find(c=>c.strip);if(strip){const sw=Math.min(W*.66,U*1.15),py=clPos(strip)[1]+U*.1;c.font=`${Math.max(10,U*.017)|0}px ${FONT}`;c.fillStyle='rgba(190,205,222,.22)';c.fillText(SPAN[0]||'',W/2-sw/2,py);c.fillText(SPAN[1]==='now'?String(new Date().getFullYear()):SPAN[1]||'',W/2+sw/2,py)}
 const big=[],LR=U*.17;c.fillStyle='rgb(214,225,240)';
 for(const d of DOTS){let f=ease(1-Math.hypot(lx-d.x,ly-d.y)/LR);if(d.core)f=Math.max(f,.36);d.h+=(f-d.h)*.15;
  if(d.h>.06)big.push(d);else{c.globalAlpha=d.a*(.7+.3*Math.sin(now*d.f+d.ph));c.beginPath();c.arc(d.x,d.y,d.r,0,7);c.fill()}}
 c.globalAlpha=1;big.sort((a,b)=>a.h-b.h);
 c.textAlign='center';c.textBaseline='top';c.font=`11px ${FONT}`;for(const d of big){const s=lerp(d.r*2,U*.062,d.h);c.globalAlpha=lerp(d.a,1,d.h)*.95;c.drawImage(SPR[d.kind][d.v],d.x-s/2,d.y-s/2,s,s);
  if(d.kind==='face'&&d.h>.72&&!depthFromCore){c.globalAlpha=(d.h-.72)/.28*.85;c.fillStyle='rgb(226,234,243)';c.fillText(NAMES[d.v],d.x,d.y+s/2+3)}}c.globalAlpha=1;
 const[pcx,pcy]=settlePt();
 for(const n of NEWD){const x=pcx+n.ox*U,y=pcy+n.oy*U,age=now-n.t,fresh=clamp(1-age/14),pl=.6+.4*Math.sin(now*2);
  c.globalCompositeOperation='lighter';glow(c,x,y,U*.03,fresh>.05?CW:CD,(.25*fresh+.12)*pl);c.globalCompositeOperation='source-over';
  const s=U*.03;c.drawImage(SPR.diag[1],x-s/2,y-s/2,s,s)}}
function drawL3(c,now){c.setTransform(DPR,0,0,DPR,0,0);c.clearRect(0,0,W,H);const GD=Math.min(W,H*1.5),k=GD/GS,rot=now*.01;
 c.save();c.translate(W/2,H/2);c.scale(1,.58);c.rotate(rot);c.globalAlpha=.9;c.drawImage(G,-GD/2,-GD/2,GD,GD);c.restore();c.globalAlpha=1;
 const a=NOWA+rot,x=W/2+Math.cos(a)*GR*k,y=H/2+Math.sin(a)*GR*k*.58;
 c.globalCompositeOperation='lighter';glow(c,x,y,16,CD,.6+.2*Math.sin(now*2));c.globalCompositeOperation='source-over';
 c.font=`11px ${FONT}`;c.fillStyle='rgba(210,222,236,.45)';c.textAlign='left';c.textBaseline='middle';c.fillText('now',x+12,y);c.fillStyle='rgba(210,222,236,.3)';c.textAlign='center';c.fillText(SPAN[0]||'',W/2,H/2)}
const drawL=[null,drawL1,drawL2,drawL3];
function addDot(){const r=rng(NEWD.length+9);NEWD.push({ox:.05+gauss(r)*.01,oy:.03+gauss(r)*.01,t:tnow()})}

/* ---------------- scene */
const P_=[];
function drawScene(now,dt){const c=X;c.setTransform(DPR,0,0,DPR,0,0);c.clearRect(0,0,W,H);hits.length=0;lastG=null;
 // breathing point: alive and still
 const ba=(1-v('sceneOn'))*clamp(1-D*1.6);
 if(ba>.003){const p=.5+.5*Math.sin(now*2*Math.PI/5.5);c.globalCompositeOperation='lighter';glow(c,W/2,H/2,U*.045*(.8+.4*p),[200,215,235],.07*ba*(.6+.4*p));glow(c,W/2,H/2,3.2,CD,(.3+.35*p)*ba);c.globalCompositeOperation='source-over'}
 // warm glow rising from an edge: something needs you
 const gl=v('glow');if(gl>.002){c.globalCompositeOperation='lighter';const R=U*(.12+.36*gl)*(1+.05*Math.sin(now*2.2));glow(c,W+U*.04,H/2,R,CA,.3*gl);
  const lg=c.createLinearGradient(0,H/2-R,0,H/2+R);lg.addColorStop(0,rgba(CA,0));lg.addColorStop(.5,rgba(CA,.5*gl));lg.addColorStop(1,rgba(CA,0));c.fillStyle=lg;c.fillRect(W-1.5,H/2-R,1.5,R*2);c.globalCompositeOperation='source-over'}
 const nodes=list('node',true).filter(n=>!n.gone||n.hold||n.al>.003||settleT);
 const choices=choicePending?[]:cur.choices;
 // variants side by side
 for(const vi of list('variant',true)){const a=vi.al;if(a<.003)continue;const p=varPose(vi),ch=choices.find(x=>String(x.id)===vi.id),hid=ch?'c:'+vi.id:'t:'+vi.id,hl=hover===hid;
  c.globalCompositeOperation='lighter';glow(c,p[0],p[1],p[2]*2.6,[190,205,230],(hl?.09:.04)*a);c.globalCompositeOperation='source-over';
  const live=nodes.filter(n=>!n.gone);
  if(live.length)drawDiagram(c,live,p[0],p[1],p[2],p[3],0,a*(hl?1:.82),0,{labels:false,main:false,hl},now);
  {const ty=p[1]+(live.length?U*.075:0),ga=a*(hl?1:.82);c.save();c.globalAlpha=ga;c.textAlign='center';c.textBaseline='middle';c.font=`600 14px ${FONT}`;const tt=vi.label,tw=c.measureText(tt).width;
   hostGlyph(c,p[0]-tw/2-12,ty,13,hostOf(vi.label+' '+vi.sub),.8);c.fillStyle='rgba(236,242,248,.95)';c.fillText(tt,p[0]+4,ty);
   if(vi.sub){c.font=`12px ${FONT}`;c.fillStyle='rgba(196,208,222,.8)';c.fillText(vi.sub,p[0],ty+20)}
   const cb=costOf(vi.sub);if(cb)costBar(c,p[0]-10,ty+40,cb,1);c.restore()}
  if(a>.5&&!vi.gone)hits.push({id:hid,x:p[0],y:p[1]+U*.04,r:Math.max(p[2]*2.2,60)})}
 // main diagram (sketch → project → settle)
 const dA=v('dA');let g=null;
 if(dA>.003&&nodes.length){
  for(const n of nodes){if(n.state==='working'&&!n.gone){n.acc=(n.acc||0)+dt*6.5;while(n.acc>1){n.acc--;P_.push({id:n.id,p:0,sp:.75+Math.random()*.5,o:(Math.random()-.5)})}}}
  g=drawDiagram(c,nodes,v('dx'),v('dy'),v('ds'),v('dr'),v('settle'),dA,v('solid'),{labels:true,main:true},now);lastG=g;
  // agent pulses travelling into working nodes, along the edge they came in by
  c.globalCompositeOperation='lighter';
  for(let j=P_.length-1;j>=0;j--){const q=P_[j],n=items.get(q.id);q.p+=dt*q.sp;if(q.p>=1||!n||n.state!=='working'||n.gone||!g.get(q.id)){P_.splice(j,1);continue}
   const b=g.get(q.id),src=flow.fwd.find(e=>e[1]===q.id),a=src&&g.get(src[0]);
   const ax=a?a.x+a.r*1.4:b.x-Math.max(b.st,b.r*3)*.62,ay=a?a.y:b.y,bx=b.x-b.r*1.25,by=b.y,off=q.o*b.r*.35*Math.sin(q.p*Math.PI);
   const e=q.p*q.p*(3-2*q.p),x=lerp(ax,bx,e),y=lerp(ay,by,e)+off,fade=Math.sin(q.p*Math.PI);
   glow(c,x,y,7,CW,.8*fade*dA);glow(c,lerp(ax,bx,Math.max(0,e-.05)),lerp(ay,by,Math.max(0,e-.05))+off,4,CW,.35*fade*dA)}
  c.globalCompositeOperation='source-over';
  // plan chip: where + effort, under the sketch
  for(const pl of list('plan',true))chip(c,v('dx'),v('dy')+U*.085,hostOf(pl.label),costOf(pl.label),pl.al*dA*(1-v('settle')),pl.label)}
 else for(const pl of list('plan',true))chip(c,W/2,H/2+U*.085,hostOf(pl.label),costOf(pl.label),pl.al,pl.label);
 // things in their true form
 const things=list('thing',true).filter(t=>t.al>.003||!t.gone);for(const t of things)t.anc=t.form==='message'?anchorOf(t):null;
 if(things.length){const n=things.filter(t=>!t.gone&&!t.anc).length||1,sz=Math.min(U*.13,W*.7/n),sp=Math.min(U*.2,W*.86/n),y0=nodes.some(x=>!x.gone)||mode==='variants'||list('view').length?H/2-U*.26:H/2-U*.03;let i=0;
  for(const t of things){if(t.anc)continue;if(!t.gone){t.tx2=W/2+(i-(n-1)/2)*sp;i++}if(t.fresh||!t.sz){t.x=t.tx2;t.y=y0;t.sz=sz;t.fresh=false}const k=1-Math.exp(-3*dt);t.x+=(t.tx2-t.x)*k;t.y+=(y0-t.y)*k;t.sz+=(sz-t.sz)*k}
  // a message rides next to its person, its tail pointing at the face
  for(const t of things){if(!t.anc)continue;const a=posOf(t.anc,g);if(!a)continue;const bw=Math.min(U*.26,280),bh=bw*.62;
   let tx=a.x+a.r*.6+bw*.5,ty=a.y-a.r*1.05-bh*.5;if(tx+bw/2>W-12)tx=a.x-a.r*.6-bw*.5;tx=clamp(tx,bw/2+12,W-bw/2-12);ty=clamp(ty,bh/2+12,H-bh/2-12);
   if(t.fresh||!t.sz){t.x=tx;t.y=ty;t.sz=bw;t.fresh=false}const k=1-Math.exp(-5*dt);t.x+=(tx-t.x)*k;t.y+=(ty-t.y)*k;t.sz+=(bw-t.sz)*k;t.tail=[a.x-t.x,a.y-t.y]}}
 // edges that touch things (flow edges are drawn by the diagram)
 for(const[a,b]of cur.edges){const A=items.get(String(a)),B=items.get(String(b));if(!A||!B||A.role==='node'&&B.role==='node')continue;const pa=posOf(A,g),pb=posOf(B,g);if(!pa||!pb)continue;
  if(A.anc===B||B.anc===A)continue;const ea=Math.min(A.al,B.al);
  if(FM){const dx=pb.x-pa.x,dy=pb.y-pa.y,L=Math.hypot(dx,dy)||1,ux=dx/L,uy=dy/L,busy=Math.max(A.w,B.w);
   FM.flow(c,pa.x+ux*pa.r*1.15,pa.y+uy*pa.r*1.15,pb.x-ux*pb.r*1.15,pb.y-uy*pb.r*1.15,now,{alpha:ea,line:.14,dots:.3+.5*busy,speed:U*(.02+.1*busy),gap:Math.max(10,U*.022),dot:busy>.3?CW:[226,233,241],glow:busy>.3})}
  else{c.strokeStyle=`rgba(200,212,226,${.16*ea})`;c.lineWidth=1;c.setLineDash([2,5]);c.beginPath();c.moveTo(pa.x,pa.y);c.lineTo(pb.x,pb.y);c.stroke();c.setLineDash([])}}
 const depthOf=t=>{let n=0,x=t;while(x&&x.on&&n<16){x=items.get(x.on);n++}return n};
 for(const t of [...things].sort((a,b)=>depthOf(a)-depthOf(b)))withHand(c,t,dt,()=>drawThing(c,t,now));
 drawViews(c,now,dt);
 // choices attached to the thing that needs you (e.g. Approve over the amber node)
 const free=choices.filter(ch=>!list('variant').some(vi=>vi.id===String(ch.id)));
 const needIt=[...items.values()].find(it=>!it.gone&&it.state==='needs'&&(it.role==='node'||it.role==='thing'));
 const ap=v('appr');T('appr',needIt&&free.length?1:0,4);
 if(needIt&&ap>.01){const p=posOf(needIt,g);if(p){const R=Math.max(16,(p.r||20)*.5);free.forEach((ch,j)=>{const x=p.x,y=p.y-(p.r||20)*2.4-j*R*2.7,id='c:'+ch.id,hl=hover===id;c.save();c.globalAlpha=ap;
   c.globalCompositeOperation='lighter';glow(c,x,y,R*2.4,CA,(hl?.35:.22)*(.8+.2*Math.sin(now*3)));c.globalCompositeOperation='source-over';
   c.fillStyle='rgba(12,9,4,.9)';c.beginPath();c.arc(x,y,R,0,7);c.fill();c.strokeStyle=rgba(CA,.9);c.lineWidth=1.6;c.stroke();c.lineWidth=2;c.lineCap=c.lineJoin='round';choiceGlyph(c,choiceIcon(ch),x,y,R*.47);c.restore();
   c.save();c.globalAlpha=ap;c.font=`600 13px ${FONT}`;c.textAlign='left';c.textBaseline='middle';c.fillStyle=rgba(CA,.95);c.fillText(ch.label,x+R+9,y);const tw=c.measureText(ch.label).width;c.restore();
   if(ap>.5)hits.push({id,x,y,r:R*1.3},{id,x:x+R+9+tw/2,y,r:Math.max(R,tw/2)})})}}
 // reply packet: light flying back to the person
 if(packet){const t=(tnow()-packet.t0)/1.5,P=packet.P;let p0=null;if(g){let best=null;for(const n of nodes)if(!best||n.li>best.li)best=n;p0=best&&g.get(best.id)}
  if(!p0||P.gone){P.replied=true;packet=null}else if(t<1){const x0=p0.x,y0=p0.y-p0.r,x1=v('rx'),y1=v('ry'),cx=(x0+x1)/2,cy=Math.min(y0,y1)-U*.18;
   const at=s=>{s=io(s);const m=1-s;return[m*m*x0+2*m*s*cx+s*s*x1,m*m*y0+2*m*s*cy+s*s*y1]};c.globalCompositeOperation='lighter';
   for(let j=12;j>=0;j--){if(t-j*.018<0)continue;const q=at(t-j*.018);glow(c,q[0],q[1],j?5:12,CD,j?.3*(1-j/12):.95)}c.globalCompositeOperation='source-over'}
  else{P.replied=true;packet=null;rip(v('rx'),v('ry'));rip(v('rx'),v('ry'));log('t','[pulse] delivered ✓✓')}}
 // the person this is about
 const P=mainP();if(P){const hp=handPose(P,v('rx'),v('ry'),v('rr'),dt),ra=P.al*hp.a,x=hp.x,y=hp.y,r=v('rr')*hp.k;if(ra>.003){
  c.globalCompositeOperation='lighter';glow(c,x,y,r*2.4,CA,.3*P.am*ra*(.85+.15*Math.sin(now*2.4)));glow(c,x,y,r*1.8,[200,214,234],(.06+(hover==='t:'+P.id?.06:0))*ra);c.globalCompositeOperation='source-over';
  if(FM)FM.draw(c,'face',x,y,r*2,{id:P.id,label:P.label||P.id,w:P.w,am:P.am,d:P.d*.65,now,alpha:ra,halo:false,hover:hover==='t:'+P.id?1:0});
  else{c.globalAlpha=ra;c.drawImage(faceFor(P.id),x-r,y-r,r*2,r*2)}c.globalAlpha=ra;
  const ba2=P.bd*ra,br=Math.max(4.5,r*.24);if(ba2>.01&&r>6){const bx=x+r*.72,by=y+r*.72;c.globalAlpha=ba2;c.fillStyle='#25d366';c.beginPath();c.arc(bx,by,br,0,7);c.fill();
   c.strokeStyle='#04140a';c.lineWidth=Math.max(1.2,br*.18);c.beginPath();c.arc(bx,by,br,0,7);c.stroke();c.strokeStyle='#fff';c.lineWidth=Math.max(1.3,br*.22);c.lineCap=c.lineJoin='round';check(c,bx,by,br*.9)}
  const rp=P.rp*ra*P.bd;if(rp>.01&&r>6){const tx=x+r*.78,ty=y-r*.7;c.globalAlpha=rp;c.fillStyle='rgba(8,11,16,.95)';c.beginPath();c.arc(tx,ty,br,0,7);c.fill();c.strokeStyle='rgba(246,249,252,.9)';c.lineWidth=1.3;c.stroke();c.lineWidth=Math.max(1.3,br*.2);check(c,tx-br*.12,ty,br*.75);check(c,tx+br*.22,ty,br*.75);c.font=`600 12px ${FONT}`;c.fillStyle='rgba(240,245,250,.92)';c.textAlign='left';c.textBaseline='middle';c.fillText('sent',tx+br+6,ty)}
  if(r>10){c.globalAlpha=ra*.85*Math.max(P.bd,.6);c.font=`600 ${Math.max(12,r*.3)|0}px ${FONT}`;c.fillStyle='rgb(210,220,232)';c.textAlign='center';c.textBaseline='top';c.fillText(P.label,x,y+r+Math.max(6,r*.18))}
  c.globalAlpha=1;if(P.al>.5&&!P.gone)hits.push({id:'t:'+P.id,x,y,r:r*1.1})}}
 // choices with words under the icons
 const da=v('dec');T('dec',!needIt&&free.length?1:0,3);
 if(da>.01&&!needIt){c.save();c.font=`12px ${FONT}`;const sp=Math.max(U*.09,54,...free.map(ch=>c.measureText(ch.label).width+22));c.restore();
  free.forEach((ch,j)=>{const k=j-(free.length-1)/2,[x0,y0]=decPos(k,sp),id='c:'+ch.id,hl=hover===id,a=clamp(da*1.6-j*.25),R=Math.max(16,U*.03),y=y0+(1-a)*10;if(a<.01)return;
  c.save();c.globalAlpha=a;if(hl){c.globalCompositeOperation='lighter';glow(c,x0,y,R*2.2,CD,.14);c.globalCompositeOperation='source-over'}
  c.fillStyle='rgba(8,11,16,.8)';c.beginPath();c.arc(x0,y,R,0,7);c.fill();c.strokeStyle=`rgba(225,234,244,${hl?.6:.22})`;c.lineWidth=1.2;c.stroke();
  c.strokeStyle=`rgba(235,242,250,${hl?1:.7})`;c.lineWidth=1.8;c.lineCap=c.lineJoin='round';choiceGlyph(c,choiceIcon(ch),x0,y,R*.42);
  c.font=`12px ${FONT}`;c.textAlign='center';c.textBaseline='top';c.fillStyle=`rgba(225,234,244,${hl?.95:.62})`;c.fillText(ch.label,x0,y+R+8);
  c.restore();if(a>.6)hits.push({id,x:x0,y:y+6,r:R*1.35})})}
 // voice: listening wave
 T('voice',/listening/i.test(cur.status||'')?1:0,2.5);const va=v('voice');if(va>.01){const[cx,cy]=decPos(0,0),w=Math.min(U*.3,260),n=36;c.strokeStyle=`rgba(235,242,250,${.75*va})`;c.lineWidth=2;c.lineCap='round';c.beginPath();
  for(let i=0;i<n;i++){const x=cx-w/2+i*w/(n-1),env=Math.sin(i/(n-1)*Math.PI),h=(.15+.85*Math.abs(Math.sin(now*5.3+i*.62)*Math.sin(now*1.9+i*.23)))*env*U*.035*va+1;c.moveTo(x,cy-h);c.lineTo(x,cy+h)}c.stroke()}
 // tap ripples
 for(let j=RIP.length-1;j>=0;j--){const q=RIP[j],t=(tnow()-q.t)/.75;if(t>=1){RIP.splice(j,1);continue}c.strokeStyle=`rgba(235,242,250,${.45*(1-t)})`;c.lineWidth=1.2;c.beginPath();c.arc(q.x,q.y,6+t*30,0,7);c.stroke()}
 if(ba>.4)hits.push({id:'point',x:W/2,y:H/2,r:14})}
/* ---------------- views: model-written HTML/JS (kind "view") in a sandboxed frame.
   allow-scripts without allow-same-origin = an opaque origin: no access to this page, Tauri or storage.
   The CSP below blocks every request (no network); only inline script/style and data: images run.
   A view sits in the world like any thing: it grows out of the point where the entity is, keeps its
   place, and leaves toward the field. A new body (a patch) cross-fades in place. */
const VIEWCSP="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:";
const worldEl=$('world'),VD=new Map();
function viewDoc(b){b=String(b||'').trim().replace(/^```[a-z]*\s*/i,'').replace(/\s*```$/,'');
 return '<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="'+VIEWCSP+'"><meta name="color-scheme" content="dark">'+
  '<style>:root{color-scheme:dark}html,body{margin:0;height:100%;background:transparent;color:#e8eef5;font:13px/1.4 -apple-system,BlinkMacSystemFont,system-ui,sans-serif;overflow:hidden}</style>'+
  // pointer events go to the shell, which uses them only for gestures this view hands over with postMessage({entity:{affords:[…]}})
  "<script>(()=>{const P=e=>parent.postMessage({entity:{ptr:e.type,x:e.clientX,y:e.clientY}},'*');['pointerdown','pointermove','pointerup','pointercancel'].forEach(k=>addEventListener(k,P,true))})()</script>"+
  '</head><body>'+b+'</body></html>'}
addEventListener('message',e=>{const m=e.data&&e.data.entity;if(!m||typeof m!=='object')return;let d=null;
 for(const x of VD.values())for(const f of x.el.querySelectorAll('iframe'))if(f.contentWindow===e.source)d=x;
 const it=d&&items.get(d.id);if(!it)return;
 if(Array.isArray(m.affords)){it.affords=m.affords.filter(a=>typeof a==='string').slice(0,12);logS(`[view] ${d.id} hands over ${it.affords.join(' ')||'nothing'}`);return}
 if(!m.ptr||typeof m.x!=='number')return;
 const r=d.el.getBoundingClientRect(),k=r.width/(d.el.offsetWidth||1),x=r.left+(8+m.x)*k,y=r.top+(8+m.y)*k,t=performance.now();
 // a press that began on a grip can end over a view's inside (its frame may get the pointer, capture or not)
 if(hp_&&!hp_.inside){if(m.ptr==='pointermove')handMove(x,y,t);else if(m.ptr==='pointerup')handUp(x,y,t);return}
 if(!(it.affords||[]).length)return;
 if(m.ptr==='pointerdown'&&!hp_)handDown(d.id,x,y,t,true);else if(m.ptr==='pointermove'&&hp_&&hp_.inside)handMove(x,y,t);else if(m.ptr==='pointerup'&&hp_&&hp_.inside)handUp(x,y,t);else if(m.ptr==='pointercancel'&&hp_&&hp_.inside){rec.cancel();const i2=items.get(hp_.id);if(i2)i2.drag=null;hp_=null}});
function viewFrame(d,body){const f=document.createElement('iframe');f.setAttribute('sandbox','allow-scripts');f.setAttribute('referrerpolicy','no-referrer');f.setAttribute('allow','');f.title=d.id;
 f.onload=()=>{f.classList.add('in');for(const o of [...d.el.querySelectorAll('iframe')])if(o!==f&&o.classList.contains('in')){o.classList.remove('in');setTimeout(()=>o.remove(),600)}};
 f.srcdoc=viewDoc(body);d.el.appendChild(f);d.body=body;logS(`[view] ${d.id}  ${String(body).length} B`)}
function drawViews(c,now,dt){const vs=list('view',true);
 for(const[id,d]of VD){const it=items.get(id);if(!it||it.role!=='view'){d.el.remove();VD.delete(id)}}
 if(!vs.length)return;
 const live=vs.filter(v=>!v.gone),n=live.length||1,busy=list('node').length||list('variant').length,others=list('thing').length||!!mainP();let i=0;
 for(const it of vs){let[w,h]=it.size||[360,220];w=clamp(w||360,120,640);h=clamp(h||220,80,420);
  const maxW=busy?Math.min(W*.42,W-32):(W-32-(n-1)*24)/n,maxH=busy?H*.34:others?H*.4:H*.56,k=Math.min(1,maxW/w,maxH/h);w*=k;h*=k;
  if(!it.gone){if(busy){it.vx2=W-w/2-24;it.vy2=H-h/2-Math.max(96,H*.14)}else{it.vx2=W/2+(i-(n-1)/2)*(w+24);it.vy2=others?Math.min(H/2+U*.08,H-h/2-Math.max(96,H*.14)):H/2-U*.03}it.vs2=1;i++}
  else{const p=settlePt();it.vx2=p[0];it.vy2=p[1];it.vs2=.06}
  if(it.vx==null){it.vx=W/2;it.vy=H/2;it.vs=.12}
  const kk=1-Math.exp(-(it.gone?1.8:3.4)*dt);it.vx+=(it.vx2-it.vx)*kk;it.vy+=(it.vy2-it.vy)*kk;it.vs+=(it.vs2-it.vs)*kk;
  let d=VD.get(it.id);if(!d){const el=document.createElement('div'),vid=it.id;el.className='view';worldEl.appendChild(el);d={id:it.id,el,body:null,k:''};VD.set(it.id,d);
   // the frame edge is a grip: every gesture works on a view without the view's help
   el.addEventListener('pointerdown',e=>{if(e.target!==el)return;e.preventDefault();try{el.setPointerCapture(e.pointerId)}catch(_){}handDown(vid,e.clientX,e.clientY,e.timeStamp,false)})}
  if(d.body!==it.body)viewFrame(d,it.body);
  const hp=handPose(it,it.vx,it.vy,Math.max(w,h),dt),vx=hp.x,vy=hp.y;
  const a=it.al*hp.a,s2=it.vs*hp.k,key=`${w|0},${h|0},${(vx-w/2).toFixed(1)},${(vy-h/2).toFixed(1)},${s2.toFixed(3)},${a.toFixed(3)},${hp.b.toFixed(1)}`;
  if(key!==d.k){d.k=key;const st=d.el.style;st.width=(w|0)+'px';st.height=(h|0)+'px';st.transform=`translate(${(vx-w/2).toFixed(1)}px,${(vy-h/2).toFixed(1)}px) scale(${s2.toFixed(3)})`;st.opacity=a.toFixed(3);st.filter=hp.b>.3?`blur(${hp.b.toFixed(1)}px)`:'none';st.pointerEvents=it.al>.5&&!it.gone?'auto':'none'}
  // on the canvas: light around it (amber = needs you, a running light = an agent on it) and its label
  const x=vx,y=vy,ww=w*s2,hh=h*s2;if(a<.003)continue;
  c.globalCompositeOperation='lighter';glow(c,x,y,Math.max(ww,hh)*.75,[200,214,234],.05*a);if(it.am>.01)glow(c,x,y,Math.max(ww,hh)*.85,CA,.25*it.am*a*(.8+.2*Math.sin(now*3.2)));c.globalCompositeOperation='source-over';
  c.strokeStyle=it.am>.3?rgba(CA,.5*a):`rgba(214,224,236,${.09*a})`;c.lineWidth=1;rrect(c,x-ww/2-.5,y-hh/2-.5,ww+1,hh+1,12*s2);c.stroke();
  if(it.w>.02)edgeLight(c,x-ww/2,y-hh/2,ww,hh,now,it.w*a);
  if(it.label&&s2>.5){c.save();c.globalAlpha=a*clamp((s2-.5)*2);c.font=`600 12px ${FONT}`;c.textAlign='center';c.textBaseline='top';c.fillStyle=it.am>.3?rgba(CA,.95):'rgba(226,234,243,.8)';c.fillText(it.label,x,y+hh/2+8);
   if(it.sub&&it.state!=='idle'){c.font=`11px ${FONT}`;c.fillStyle=it.state==='needs'?rgba(CA,.9):it.state==='working'?rgba(CW,.85):'rgba(190,203,218,.6)';c.fillText(it.sub,x,y+hh/2+25)}c.restore();
   if(it.al>.5&&!it.gone)hits.push({id:'t:'+it.id,x,y:y+hh/2+14,r:Math.max(14,c.measureText(it.label).width/2)})}}}
// a patch: only some fields of things already on screen (e.g. a view's new body)
function applyPatch(p){if(!p||typeof p!=='object')return;let s;
 if(TK)s=TK.applyPatch(cur,p);else{s={...cur,things:cur.things.map(t=>({...t}))};if(p.caption!=null)s.caption=p.caption;
  for(const tp of Array.isArray(p.things)?p.things:[]){if(!tp||tp.id==null)continue;const t=s.things.find(x=>String(x.id)===String(tp.id));
   if(t)Object.assign(t,tp);else if(tp.label!=null&&tp.kind)s.things.push({state:'idle',...tp})}}
 logS(`[patch] ${(p.things||[]).map(t=>t&&t.id).join(' ')}${p.focus!=null?' focus='+p.focus:''}`);applyScene(s)}
function anchorOf(t){let best=null;const P=mainP();
 for(const[a,b]of cur.edges){const o=String(a)===t.id?String(b):String(b)===t.id?String(a):null;const it=o!=null&&items.get(o);if(it&&!it.gone&&(it===P||it.form==='face'))best=it}
 if(!best&&P&&!P.gone)best=P;return best}
function posOf(it,g){if(it.role==='node'){const p=g&&g.get(it.id);return p||null}if(it.role==='person'&&it===mainP())return it.sx!=null?{x:it.sx,y:it.sy,r:it.sr}:{x:v('rx'),y:v('ry'),r:v('rr')};if(it.role==='thing')return{x:it.sx??it.x,y:it.sy??it.y,r:(it.sr??it.sz)*.4};if(it.role==='view'&&it.sx!=null)return{x:it.sx,y:it.sy,r:it.sr*.3};return null}
function drawThing(c,it,now){const a=it.al*(it.hf??1);if(a<.003)return;const x=it.x,y=it.y,sz=it.sz,id='t:'+it.id,hl=hover===id;it.h+=((hl?1:0)-it.h)*.12;
 if(it.form){drawForm(c,it,now,a,id);return}const k=1+it.h*.07,f=fam(it.kind),img=sprFor(it.kind,it.id),s=sz*k/SZ;
 c.globalCompositeOperation='lighter';glow(c,x,y,sz*.95,[200,214,234],(.07+.07*it.h)*a);if(it.am>.01)glow(c,x,y,sz*1.1,CA,.28*it.am*a*(.8+.2*Math.sin(now*3.2)));if(it.d>.01)glow(c,x,y,sz,CD,.05*it.d*a);c.globalCompositeOperation='source-over';
 c.globalAlpha=a*(.85+.15*it.h);c.drawImage(img,x-sz*k/2,y-sz*k/2,sz*k,sz*k);c.globalAlpha=1;
 const cd=CARD[f]||CARD.diag;
 if(it.w>.02)edgeLight(c,x-sz*k/2+cd[0]*s,y-sz*k/2+cd[1]*s,cd[2]*s,cd[3]*s,now,it.w*a);
 if(it.flash>.01){c.strokeStyle=rgba(CD,it.flash*.55*a);c.lineWidth=1.5;c.beginPath();c.arc(x,y,sz*.5*(1+(1-it.flash)*.8),0,7);c.stroke()}
 c.textAlign='center';c.textBaseline='top';const ly=y+sz*k/2+(f==='face'?6:-cd[1]*s*.4+4);
 c.font=`600 12px ${FONT}`;c.fillStyle=it.am>.3?rgba(CA,.95*a):`rgba(226,234,243,${.85*a})`;c.fillText(it.label,x,ly);
 if(it.sub&&(it.state!=='idle'||it.h>.3)){let sub=it.sub;if(it.state==='done'&&!/^✓/.test(sub))sub='✓ '+sub;c.font=`11px ${FONT}`;c.fillStyle=it.state==='needs'?rgba(CA,.9*a):it.state==='working'?rgba(CW,.85*a):`rgba(190,203,218,${.6*a})`;sub.split('\n').forEach((t,j)=>c.fillText(t,x,ly+17+j*15))}
 if(it.al>.5&&!it.gone)hits.push({id,x,y,r:sz*.5})}

// a thing in its true form (src/forms.js): working = light moving on it, needs = it comes forward in amber, done = it settles and dims
function drawForm(c,it,now,a,id){const x=it.x,y=it.y,sz=it.sz;
 if(it.form!=='message'){c.globalCompositeOperation='lighter';glow(c,x,y,sz*.9,[200,214,234],(.05+.06*it.h)*a);c.globalCompositeOperation='source-over'}
 const b=FM.draw(c,it.form,x,y,sz,{id:it.id,label:it.label,sub:it.sub,body:it.body,w:it.w,am:it.am,d:it.d,now,alpha:a,hover:it.h,tail:it.tail,hum:it.hum&&it.state==='done'});if(!b)return;
 if(it.flash>.01){c.strokeStyle=rgba(CD,it.flash*.55*a);c.lineWidth=1.5;c.beginPath();c.arc(b.x,b.y,Math.max(b.w,b.h)*.55*(1+(1-it.flash)*.6),0,7);c.stroke()}
 // words: the label under it (a message speaks for itself; a large polaroid carries its own caption)
 let ly=b.y+b.h/2+6;c.textAlign='center';c.textBaseline='top';
 if(it.form!=='message'&&!(it.form==='photo'&&sz>=80)){c.font=`600 12px ${FONT}`;c.fillStyle=it.am>.3?rgba(CA,.95*a):`rgba(226,234,243,${.85*a})`;c.fillText(it.label,x,ly);ly+=17}
 if(it.sub&&(it.state!=='idle'||it.h>.3)){let sub=it.sub;if(it.state==='done'&&!/^✓/.test(sub))sub='✓ '+sub;c.font=`11px ${FONT}`;c.fillStyle=it.state==='needs'?rgba(CA,.9*a):it.state==='working'?rgba(CW,.85*a):`rgba(190,203,218,${.6*a})`;sub.split('\n').forEach((t,j)=>c.fillText(t,x,ly+j*15))}
 if(it.al>.5&&!it.gone)hits.push({id,x:b.x,y:b.y,r:Math.max(b.w,b.h)*.52})}
function updateItems(dt,now){const k=1-Math.exp(-4*dt),ka=1-Math.exp(-2*dt),kh=1-Math.exp(-1.4*dt);
 for(const it of [...items.values()]){it.w+=((it.state==='working'&&!it.gone)-it.w)*k;it.am+=((it.state==='needs'&&!it.gone)-it.am)*k;it.d+=((it.state==='done')-it.d)*k;it.flash=Math.max(0,it.flash-dt*1.1);
  if(it.role==='node'){it.lx+=((it.tx??it.lx)-it.lx)*k*.8;it.ky+=((it.ty??it.ky)-it.ky)*k*.8}
  let tgt=it.alt;if(it.gone&&it.hold&&now<it.hold)tgt=1;if(it.role==='person'&&!it.gone&&knock)tgt=0;
  it.al+=(tgt-it.al)*(it.gone&&it.hold?kh:ka);if(Math.abs(tgt-it.al)<1e-3)it.al=tgt;
  it.bd+=((it.role==='person'&&!it.gone&&!!(it.body||it.sub))-it.bd)*(1-Math.exp(-1.8*dt));it.rp+=((it.replied?1:0)-it.rp)*(1-Math.exp(-4*dt));
  if(it.gone&&it.al<.003&&(!it.hold||now>it.hold)&&!(it.role==='node'&&v('dA')>.003))items.delete(it.id)}
 if(settleT&&now-settleT>6&&!list('node').length){settleT=0;S('settle',0)}}

/* ---------------- loop */
let last=0;const lst=[null,{},{},{}];
function frame(ms){const now=ms/1000,dt=Math.min(.05,last?now-last:.016);last=now;const pn=performance.now(),tn=tnow();
 if(!drag&&pn-lastWheel>360)Dt=Math.round(Dt);
 if(Dt>0&&!drag&&pn-lastInput>40000)Dt=0;
 D+=(Dt-D)*(1-Math.exp(-4.2*dt));if(Math.abs(D-Dt)<1e-4)D=Dt;
 const tx=mx<-999?W/2:mx,ty=my<-999?H/2:my;pmx+=(tx-pmx)*(1-Math.exp(-3*dt));pmy+=(ty-pmy)*(1-Math.exp(-3*dt));
 const settling=settleT&&tn-settleT<2.2;T('dA',(mode==='sketch'||mode==='project'||settling)?1:0,mode==='variants'?3:mode==='none'?1.2:1.5);
 if(rec){const g=rec.tick(pn);if(g)doGesture(g,pn,hp_&&hp_.inside)}
 applyPoses();stepV(dt);updateItems(dt,tn);lastDt=dt;
 const dim=1-.8*v('sceneOn');
 for(let L=1;L<=3;L++){const d=D-L;let s,b,o;if(d<0){s=1+d*.3;b=-d*14;o=1+d*1.08}else{s=1+d*1.3;b=d*18;o=1-d*1.4}
  o=clamp(o)*dim;const c=Lc[L],st=lst[L];
  if(o<.004){if(st.o!==0){c.style.opacity='0';st.o=0}continue}
  const px=(W/2-pmx)*.012*L*(1+Math.max(0,d)*2),py=(H/2-pmy)*.012*L*(1+Math.max(0,d)*2);if(L===1){l1t.px=px;l1t.py=py;l1t.s=s}
  const os=o.toFixed(3),tr=`translate3d(${px.toFixed(1)}px,${py.toFixed(1)}px,0) scale(${s.toFixed(4)})`,fl=b>.4?`blur(${b.toFixed(1)}px)`:'none';
  if(st.o!==os){c.style.opacity=os;st.o=os}if(st.t!==tr){c.style.transform=tr;st.t=tr}if(st.f!==fl){c.style.filter=fl;st.f=fl}
  const lx=mx<-999?-9999:(mx-W/2-px)/s+W/2,ly=my<-999?-9999:(my-H/2-py)/s+H/2;
  drawL[L](Lx[L],now,lx,ly)}
 {const l=Math.round(Dt);if(l!==lvl){lvl=l;clearTimeout(lvlTm);lvlTm=setTimeout(()=>{if(cur.caption||cur.things.length)return;caption(DEPTHCAP[lvl],true)},380)}}
 drawScene(now,dt);updateQuote();
 if(htPending.length){const done=performance.now();for(const h of htPending){h.frames++;h.paint=done;h.ms=+(done-h.input).toFixed(2);h.apply_ms=+(h.applied-h.input).toFixed(2);HT.push(h);if(h.gesture!=='drag-move'&&h.gesture!=='pinch-move')log('s',`[frame] ${h.gesture} ${h.id}: input → drawn ${h.ms} ms (applied ${h.apply_ms} ms, same frame)`)}htPending=[];if(HT.length>500)HT.splice(0,HT.length-500)}
 requestAnimationFrame(frame)}

log('u','[boot]  entity shell up · waiting for the core at '+WSURL);
log('t','[depth] sample field until the core sends {"depth":…}');
resize();requestAnimationFrame(frame);connect();
// for tests and the console
window.entity={applyScene,applyPatch,setDepth,handle,items,get mode(){return mode},get scene(){return cur},touchLog:HT,hand:hk,hits,recognizer:rec};
if(params.get('demo')==='touch'){const sc2=document.createElement('script');sc2.src='../dev/touch-demo.js';document.body.appendChild(sc2)}
})();
