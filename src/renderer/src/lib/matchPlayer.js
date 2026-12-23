// Draws the film of a match (made by ReplayEngine.exe) on a canvas, with WebGL 2. No page, no other script:
//   const p = matchPlayer(canvas, data, {hud: true, onDraw: tick => {}});  await p.ready;
//   p.draw(tick, fraction)        one picture (fraction: 0 to 1 of the way to the next tick)
//   p.draw(tick, 0, [l, t, r, b]) the same seen from a place of your choice, without the scores
//   p.play(); p.pause(); p.seek(tick); p.speed = 0.5; p.tickAt(ms); p.timeAt(tick); p.destroy()
//   p.sound = true                only when the film has some (p.hasSound); off by default. Call p.play() from a click
//   p.setTune({file, start, length}); p.music = 0.4      the tune of the map and its volume, 0: none
// The size of the canvas is the size of the picture (16:9); after a change, call p.draw().
// Vector pictures are drawn once each on one small canvas and kept in a fixed set of textures: the video memory never grows.
export function matchPlayer(v,D,o={}){
const F=D.frames,N=F.length,words={damage:'damage',goal:'goal',goals:'goals',...o.words};
let k=0,smooth=0,on=false,last=0,clock=0,dead=false;
const plats=[];{let p={};for(const f of F){if(f[3])p=f[3];plats.push(p)}}
const SIZE=2048,SMALL=6,PAGES=8,BIG=384;                                        // pages of the atlas; the last ones hold the big pictures
const gl=v.getContext('webgl2',{alpha:false,antialias:true,powerPreference:'high-performance',preserveDrawingBuffer:!!o.keep});
if(!gl)throw new Error('WebGL 2 is not available');

// ---- vector pieces, on a canvas in ordinary memory
const pen=Object.assign(document.createElement('canvas'),{width:SIZE,height:SIZE}),g=pen.getContext('2d',{willReadFrequently:true});
const pieces=new Array(D.pieces.length);
const piece2=i=>pieces[i]||(pieces[i]=D.pieces[i].map(l=>({p:new Path2D(l.d),l,c:null})));
function paint(l){if(typeof l.fill=='string')return l.fill;const f=l.fill,G=f.kind=='linear'?g.createLinearGradient(-819.2,0,819.2,0):g.createRadialGradient(f.focal*819.2,0,0,0,0,819.2);
for(const[at,c,a]of f.stops)G.addColorStop(at,c+Math.round(a*255).toString(16).padStart(2,'0'));return G}
function piece(q,i){for(const e of piece2(i)){const l=e.l,c=e.c||(e.c=paint(l));q.save();q.transform(...l.m);const a=q.globalAlpha;q.globalAlpha=a*l.a;
if(l.w!==undefined){q.strokeStyle=c;q.lineWidth=Math.max(l.w,.05);q.lineJoin=q.lineCap='round';q.stroke(e.p)}
else if(typeof l.fill=='string'){q.fillStyle=c;q.fill(e.p,'evenodd')}
else if(l.fill){q.clip(e.p,'evenodd');q.transform(...l.fill.m);q.fillStyle=c;q.fillRect(-1e4,-1e4,2e4,2e4)}q.restore()}}
function bones(q,P){for(const[i,a,b,c,d,e,f,al]of P){q.save();q.globalAlpha=al;q.transform(a,b,c,d,e,f);piece(q,i);q.restore()}}
const boxes=new Array(D.pieces.length);
const boxOf=i=>boxes[i]||(boxes[i]=(()=>{let a=1e9,b=1e9,c=-1e9,d=-1e9;for(const l of D.pieces[i]){const q=l.d.match(/-?[\d.]+/g)||[],m=l.m,e=(l.w||0)/2*Math.max(1,Math.hypot(m[0],m[1]));
for(let i=0;i+1<q.length;i+=2){const x=+q[i],y=+q[i+1],X=m[0]*x+m[2]*y+m[4],Y=m[1]*x+m[3]*y+m[5];a=Math.min(a,X-e);b=Math.min(b,Y-e);c=Math.max(c,X+e);d=Math.max(d,Y+e)}}return[a,b,c,d]})());
const bounds=new Map();
function boundsOf(key,P){let r=bounds.get(key);if(r===undefined){let a=1e9,b=1e9,c=-1e9,d=-1e9;for(const[i,p,q,r,t,x,y]of P){const B=boxOf(i);if(B[0]>B[2])continue;for(const X of[B[0],B[2]])for(const Y of[B[1],B[3]]){const u=p*X+r*Y+x,w=q*X+t*Y+y;a=Math.min(a,u);c=Math.max(c,u);b=Math.min(b,w);d=Math.max(d,w)}}
bounds.set(key,r=c>a&&d>b?[a,b,c,d]:null)}return r}

// ---- the card
let prog,vao,buf,atlas,white,pages,sprites,textures,hudTex,U;
const VERTS=6*4096,W=13,data=new Float32Array(VERTS*W);let count=0,bound=null,frame=0;
function setup(){
const sh=(t,s)=>{const x=gl.createShader(t);gl.shaderSource(x,s);gl.compileShader(x);if(!gl.getShaderParameter(x,gl.COMPILE_STATUS)&&!gl.isContextLost())throw new Error(gl.getShaderInfoLog(x));return x};
prog=gl.createProgram();gl.attachShader(prog,sh(gl.VERTEX_SHADER,`#version 300 es
layout(location=0)in vec2 p;layout(location=1)in vec3 t;layout(location=2)in float a;layout(location=3)in vec3 m;layout(location=4)in vec3 n;layout(location=5)in float z;
uniform vec2 s;out vec3 T;out float A;out vec3 M;out vec3 B;void main(){gl_Position=vec4(p.x*s.x-1.,1.-p.y*s.y,0.,1.);T=t;A=a;M=m;B=n;}`));
gl.attachShader(prog,sh(gl.FRAGMENT_SHADER,`#version 300 es
precision mediump float;precision mediump sampler2DArray;in vec3 T;in float A;in vec3 M;in vec3 B;uniform sampler2DArray P;uniform sampler2D I;out vec4 C;
void main(){vec4 c=T.z<-.5?texture(I,T.xy):texture(P,T);C=vec4(min(c.rgb*M+B*c.a,vec3(c.a)),c.a)*A;}`));
gl.linkProgram(prog);gl.useProgram(prog);U=gl.getUniformLocation(prog,'s');gl.uniform1i(gl.getUniformLocation(prog,'P'),0);gl.uniform1i(gl.getUniformLocation(prog,'I'),1);
vao=gl.createVertexArray();gl.bindVertexArray(vao);buf=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,buf);gl.bufferData(gl.ARRAY_BUFFER,data.byteLength,gl.DYNAMIC_DRAW);
let at=0;for(const[i,n]of[[0,2],[1,3],[2,1],[3,3],[4,3],[5,1]]){gl.enableVertexAttribArray(i);gl.vertexAttribPointer(i,n,gl.FLOAT,false,W*4,at*4);at+=n}
gl.disable(gl.DEPTH_TEST);gl.enable(gl.BLEND);gl.blendFunc(gl.ONE,gl.ONE_MINUS_SRC_ALPHA);gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL,true);
atlas=gl.createTexture();gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D_ARRAY,atlas);gl.texStorage3D(gl.TEXTURE_2D_ARRAY,1,gl.RGBA8,SIZE,SIZE,PAGES);
for(const[a,b]of[[gl.TEXTURE_MIN_FILTER,gl.LINEAR],[gl.TEXTURE_MAG_FILTER,gl.LINEAR],[gl.TEXTURE_WRAP_S,gl.CLAMP_TO_EDGE],[gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE]])gl.texParameteri(gl.TEXTURE_2D_ARRAY,a,b);
white=texture(null,1,1,new Uint8Array([255,255,255,255]));pages=Array.from({length:PAGES},()=>({x:0,y:0,h:0,used:0,keys:[]}));sprites=new Map();textures=new Map();hudTex=null;hudKey='';count=0;bound=null}
function texture(src,w,h,raw){const t=gl.createTexture();gl.activeTexture(gl.TEXTURE1);gl.bindTexture(gl.TEXTURE_2D,t);
if(raw)gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,w,h,0,gl.RGBA,gl.UNSIGNED_BYTE,raw);else{gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,src);gl.generateMipmap(gl.TEXTURE_2D)}
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,raw?gl.LINEAR:gl.LINEAR_MIPMAP_LINEAR);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.LINEAR);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_S,gl.CLAMP_TO_EDGE);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE);bound=null;return t}
function flush(){if(!count)return;gl.activeTexture(gl.TEXTURE1);gl.bindTexture(gl.TEXTURE_2D,bound||white);gl.bufferSubData(gl.ARRAY_BUFFER,0,data,0,count*W);gl.drawArrays(gl.TRIANGLES,0,count);count=0}
/// One rectangle [x, y, w, h] of the space of m; uv = [u0, v0, u1, v1], layer < 0: the texture `t`.
function quad(m,x,y,w,h,uv,layer,t,alpha,tone){if(count+6>VERTS||t&&t!==bound){flush();if(t)bound=t}
const M=tone?[(tone[0]>>16&255)/255,(tone[0]>>8&255)/255,(tone[0]&255)/255,(tone[1]>>16&255)/255,(tone[1]>>8&255)/255,(tone[1]&255)/255]:[1,1,1,0,0,0];
for(const[a,b]of[[0,0],[1,0],[0,1],[1,0],[1,1],[0,1]]){const X=x+a*w,Y=y+b*h;let i=count++*W;data[i++]=m[0]*X+m[2]*Y+m[4];data[i++]=m[1]*X+m[3]*Y+m[5];data[i++]=a?uv[2]:uv[0];data[i++]=b?uv[3]:uv[1];data[i++]=layer;data[i++]=alpha;for(const q of M)data[i++]=q}}

// ---- pictures kept in the atlas: one per pose and size
function room(w,h){const big=w>BIG||h>BIG,a=big?SMALL:0,b=big?PAGES:SMALL;
const fits=p=>{if(p.x+w<=SIZE&&p.y+Math.max(p.h,h)<=SIZE)return true;if(p.y+p.h+h<=SIZE&&w<=SIZE){p.y+=p.h;p.x=p.h=0;return true}return false};
let i=-1;for(let j=a;j<b;j++)if(pages[j].open&&fits(pages[j])){i=j;break}
if(i<0){i=a;for(let j=a;j<b;j++)if(pages[j].used<pages[i].used)i=j;if(pages[i].used>=frame)flush();for(const q of pages[i].keys)sprites.delete(q);for(let j=a;j<b;j++)pages[j].open=false;Object.assign(pages[i],{x:0,y:0,h:0,keys:[],open:true})}
const p=pages[i],r=[p.x,p.y,i];p.x+=w;p.h=Math.max(p.h,h);return r}
function sprite(key,P,scale){const B=boundsOf(key,P);if(!B)return null;let z=Math.pow(2,Math.ceil(Math.log2(Math.max(scale,.02))*2)/2);z=Math.min(z,1400/Math.max(B[2]-B[0],B[3]-B[1]),8);
const id=key+'|'+z.toFixed(4);let s=sprites.get(id);if(s){pages[s.page].used=frame;return s}
const w=Math.ceil((B[2]-B[0])*z)+4,h=Math.ceil((B[3]-B[1])*z)+4,[x,y,page]=room(w,h);
g.setTransform(1,0,0,1,0,0);g.globalAlpha=1;g.clearRect(0,0,w,h);g.save();g.beginPath();g.rect(0,0,w,h);g.clip();g.setTransform(z,0,0,z,2-B[0]*z,2-B[1]*z);bones(g,P);g.restore();
gl.activeTexture(gl.TEXTURE0);gl.texSubImage3D(gl.TEXTURE_2D_ARRAY,0,x,y,page,w,h,1,gl.RGBA,gl.UNSIGNED_BYTE,pen);
s={x:B[0]-1/z,y:B[1]-1/z,w:(w-2)/z,h:(h-2)/z,uv:[(x+1)/SIZE,(y+1)/SIZE,(x+w-1)/SIZE,(y+h-1)/SIZE],page};pages[page].used=frame;pages[page].keys.push(id);sprites.set(id,s);return s}
const mul=(m,a,b,c,d,x,y)=>[m[0]*a+m[2]*b,m[1]*a+m[3]*b,m[0]*c+m[2]*d,m[1]*c+m[3]*d,m[0]*x+m[2]*y+m[4],m[1]*x+m[3]*y+m[5]];
const spin=(m,r)=>r?mul(m,Math.cos(r),Math.sin(r),-Math.sin(r),Math.cos(r),0,0):m;
function show(m,pose,alpha=1,tone=0){const P=D.poses[pose];if(!P||!P.length||alpha<=0)return;const s=sprite(pose,P,Math.max(Math.hypot(m[0],m[1]),Math.hypot(m[2],m[3])));if(s)quad(m,s.x,s.y,s.w,s.h,s.uv,s.page,null,alpha,tone)}
function image(m,i,w,h){const e=images[i];let t=textures.get(i);if(!t){if(!e.complete||!e.naturalWidth)return;flush();t=texture(e);textures.set(i,t)}quad(m,0,0,w,h,[0,0,1,1],-1,t,1,0)}

const images=D.images.map(u=>{const i=new Image();i.crossOrigin='anonymous';i.src=u;return i});
// the countdown, and the last words of the match, on the 1152 by 768 screen of the game
function calls(){if(!D.calls||o.calls===false)return;const n=k+smooth,z=v.height/768;for(const[at,P,x,y]of D.calls){const i=Math.floor((n-at)*.384);if(i<0||!P.length)continue;if(i>=P.length&&at<N-400)continue;show([z,0,0,z,v.width/2+(x-576)*z,y*z],P[Math.min(i,P.length-1)])}}
const ready=Promise.all(images.map(i=>i.decode().catch(()=>{})));
const on2=(m,plat,P)=>plat!=null&&P[plat]?mul(m,1,0,0,1,P[plat][0],P[plat][1]):m;
const part=(m,[i,q,w,h,plat],P)=>image(mul(on2(m,plat,P),...q),i,w,h);
function moving(m,[poses,q,off,plat],P){const n=poses.length;if(n)show(mul(on2(m,plat,P),...q),poses[((Math.floor(off+(k+smooth)*.384)%n)+n)%n])}
function fighter(m,r,fade=1,tone=0,size=1){if(r[0]<0)return;let q=spin(mul(m,1,0,0,1,r[1],r[2]),r[4]);if(r[3]||size!=1)q=mul(q,r[3]?-size:size,0,0,size,0,0);show(q,r[0],fade,tone)}
// ---- one picture: between two steps the places are blended, the animations are not
const mix=(a,b,t)=>a+(b-a)*t;
function draw(n=k,t=smooth,look=null){if(dead||gl.isContextLost())return;frame++;k=Math.max(0,Math.min(N-1,Math.floor(n)));smooth=t;
const A=F[k],B=F[Math.min(k+1,N-1)],w=v.width,h=v.height,jolt=A[10]&&o.shake!==false&&!look?A[10]*w/1536:0,ja=jolt?(Math.sin(k*127.1)*43758.5453%1+1)*Math.PI:0,box=look||A[2].map((q,i)=>mix(q,B[2][i],t)),s=w/(box[2]-box[0]);
gl.viewport(0,0,w,h);gl.useProgram(prog);gl.bindVertexArray(vao);gl.bindBuffer(gl.ARRAY_BUFFER,buf);gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D_ARRAY,atlas);gl.uniform2f(U,2/w,2/h);gl.clearColor(.1,.13,.19,1);gl.clear(gl.COLOR_BUFFER_BIT);
if(D.back!=null){const i=images[D.back];if(i.naturalWidth){const e=w/1536,z=Math.max((w+4*e)/i.naturalWidth,(h+4*e)/i.naturalHeight),m=[z,0,0,z,-e,-e];image(m,D.back,i.naturalWidth,i.naturalHeight);for(const q of D.sky)moving(m,q,{})}}
const m=[s,0,0,s,-box[0]*s+jolt*Math.cos(ja),-box[1]*s+jolt*Math.sin(ja)],bubbles=[],P=plats[k];
const bots=w=>A[8].forEach((r,i)=>{if(r[6]!=w)return;const q=B[8][i],n=q&&q[6]==w&&Math.hypot(q[1]-r[1],q[2]-r[2])<90;fighter(m,n?[r[0],mix(r[1],q[1],t),mix(r[2],q[2],t),r[3],0]:r,1,r[7],r[5])});
bots(1);for(const p of D.parts)part(m,p,P);for(const q of D.mid)moving(m,q,P);
if(D.shadow!=null)for(const[x,y,w,h,a,r]of A[6]){const q=mul(spin(mul(m,1,0,0,1,x,y),r),w,0,0,h,0,0),z=sprite('shadow',[[D.shadow,1,0,0,1,0,0,1]],s*2);if(z)quad(q,z.x,z.y,z.w,z.h,z.uv,z.page,null,a,0)}
bots(0);for(const[i,r]of A[7].entries()){const q=B[7][i];fighter(m,q&&Math.hypot(q[1]-r[1],q[2]-r[2])<60?[r[0],mix(r[1],q[1],t),mix(r[2],q[2],t),r[3],0]:r,1,r[5])}
for(const r of A[1])fighter(m,r,r[5]);
for(const j of A[5]){if(j>=0){const e=A[4][j];fighter(m,e,1,0,e[5]);continue}const i=-1-j,r=A[0][i],q=B[0][i];if(!r){ball(m,A[9],B[9],t);continue}const near=q[0]>=0&&Math.hypot(q[1]-r[1],q[2]-r[2])<130;let w=near?[r[0],mix(r[1],q[1],t),mix(r[2],q[2],t),r[3],r[4]]:r;
// who is out of sight is shown at the edge, in a bubble that points to the place
if(D.bubble&&(r[9]==0||r[9]==5)&&r[0]>=0){const H=w[1]<box[0]?-1:w[1]>box[2]?1:0,V=w[2]<box[1]?-1:w[2]>box[3]?1:0;if(H||V){w=[...w];if(H)w[1]=H<0?box[0]+210:box[2]-210;if(V)w[2]=(V<0?box[1]+210:box[3]-210)+80;bubbles.push([w[1],w[2]-80,Math.atan2(V,H)])}}
fighter(m,w,1,r[10])}
for(const[x,y,a]of bubbles)show(spin(mul(m,1,0,0,1,x,y),a),D.bubble[Math.floor((k+smooth)*.384)%D.bubble.length]);
for(const p of D.front)part(m,p,P);
if(!look)calls();if(o.hud!==false&&!look)hud(A[0],D.t0+16*k);flush();if(o.onDraw)o.onDraw(k)}
function ball(m,a,b,t){if(!a)return;const[body,shade,front,rear,x0,y0,turn,sx,sy,roll,glow,way,tone]=a,near=b&&Math.hypot(b[4]-x0,b[5]-y0)<130,q=mul(m,1,0,0,1,near?mix(x0,b[4],t):x0,near?mix(y0,b[5],t):y0);
const at=(pose,r,inner,fade,tn)=>show(spin(mul(spin(q,r),sx,0,0,sy,0,0),inner),pose,fade,tn);
if(glow)at(rear,way,0,glow,tone);at(body,turn,roll,1,0);at(shade,turn,-turn,1,0);if(glow)at(front,way,0,glow,tone)}
// ---- the scores: drawn again only when they change
const board=document.createElement('canvas'),b=board.getContext('2d',{willReadFrequently:true});let hudKey='';const heads=[];
function hud(R,ms){const u=v.height/720,mine=D.goals&&D.sim.filter(x=>x[0]<=ms),goals=D.goals&&D.goals.filter(x=>x[0]<=ms),key=u+'|'+R.map(r=>[Math.round(r[5]),r[6],r[9]==7||r[9]==8]).join('|')+(goals?goals.length+'/'+mine.length:'');
if(key!==hudKey){hudKey=key;const W2=Math.round(v.width),H2=Math.ceil(140*u);if(board.width!=W2||board.height!=H2){board.width=W2;board.height=H2}b.setTransform(1,0,0,1,0,0);b.globalAlpha=1;b.clearRect(0,0,W2,H2);b.setTransform(u,0,0,u,0,0);b.textBaseline='middle';const w=1280/R.length;
if(goals){const s=q=>goals.filter(x=>x[1]==q).length;b.fillStyle='rgba(10,13,18,.62)';b.beginPath();b.roundRect(580,R.length%2?82:12,120,46,12);b.fill();b.font='700 28px system-ui';b.textAlign='center';const y=R.length%2?106:36;b.fillStyle=D.colors[0];b.fillText(s(1),612,y);b.fillStyle='#fff';b.fillText('–',640,y-1);b.fillStyle=D.colors[1];b.fillText(s(2),668,y)}
R.forEach((r,i)=>{const x=w*i+w/2,out=r[9]==7||r[9]==8,c=D.colors[D.teams?D.teams[i]-1:i%D.colors.length];b.globalAlpha=out?.35:1;const d=Math.min(r[5]/300,1),hue=60-d*60,light=95-d*45;b.fillStyle='rgba(10,13,18,.62)';b.beginPath();b.roundRect(x-105,12,210,58,12);b.fill();
b.fillStyle=c;b.beginPath();b.arc(x-76,41,25,0,7);b.fill();b.fillStyle='#22303f';b.beginPath();b.arc(x-76,41,22,0,7);b.fill();
const P=D.poses[D.faces[i]],B=P&&P.length?boundsOf(D.faces[i],P):null;if(B){const z=44/Math.max(B[2]-B[0],B[3]-B[1]);b.save();b.translate(x-76-(B[0]+B[2])/2*z,41-(B[1]+B[3])/2*z);b.scale(z,z);const keep=b.globalAlpha;bones(b,P);b.restore();b.globalAlpha=keep}
b.strokeStyle='#0c1016';b.lineWidth=6;b.beginPath();b.arc(x-76,41,25,.15,2.2);b.stroke();b.strokeStyle=`hsl(${hue} 90% ${light}%)`;b.lineWidth=4;b.beginPath();b.arc(x-76,41,25,.18,2.17);b.stroke();
b.textAlign='left';b.fillStyle='#fff';b.font='600 16px system-ui';b.fillText(D.players?D.players[i]:D.names[i],x-44,30,144);const n=mine&&mine.filter(x=>x[1]==i).length;
b.font='13px system-ui';b.fillStyle='#c4ccd6';b.fillText(mine?n+' '+(n==1?words.goal:words.goals):Math.round(r[5])+' '+words.damage+(r[6]?'   '+'●'.repeat(Math.min(r[6],10)):''),x-44,52,144)});
flush();if(hudTex)gl.deleteTexture(hudTex);hudTex=texture(board)}
quad([1,0,0,1,0,0],0,0,board.width,board.height,[0,0,1,1],-1,hudTex,1,0)}
// ---- what comes next is drawn ahead, a little after each picture
let ahead=0;
function prepare(){const end=performance.now()+3;if(ahead<k||ahead>k+90)ahead=k+1;for(;ahead<Math.min(N,k+60)&&performance.now()<end;ahead++){const A=F[ahead],s=v.width/(A[2][2]-A[2][0]);for(const[j,size]of[[0,0],[1,0],[4,1],[7,0],[8,1]])for(const r of A[j])if(r[0]>=0&&D.poses[r[0]].length){sprite(r[0],D.poses[r[0]],s*(size?r[5]:1));if(performance.now()>end)return}}}
// ---- sound: only when the film has some and it is asked for
let ears=null,out=null,heard=0,song=null,songOut=null;const buffers=[];
let tune=null;
function listen(){if(ears)return;ears=new AudioContext();out=ears.createGain();out.gain.value=api.sound?volume:0;out.connect(ears.destination);songOut=ears.createGain();songOut.gain.value=api.music;songOut.connect(ears.destination);
if(tune)loadSong();if(D.sound)D.sound.files.forEach(async(u,i)=>{buffers[i]=await get(u)})}
const get=async u=>{try{return await ears.decodeAudioData(await(await fetch(u)).arrayBuffer())}catch(e){return null}};
function loadSong(){const t=tune;song=null;get(t.file).then(b=>{if(t!==tune)return;song=b;if(on)startSong()})}
let songNode=null;
function stopSong(){if(songNode){try{songNode.stop()}catch(e){}songNode=null}}
// the music follows the time of the match at normal speed; it is silent at other speeds
function startSong(){stopSong();if(!song||!on||api.music<=0||api.speed!=1)return;const a=tune.start||0,n=tune.length>1?Math.min(tune.length,song.duration-a):song.duration-a;songNode=ears.createBufferSource();songNode.buffer=song;songNode.loop=true;songNode.loopStart=a;songNode.loopEnd=a+n;songNode.connect(songOut);songNode.start(0,a+clock*16/1000%n)}
const first=n=>{let a=0,b=D.sound.cues.length;while(a<b){const m=a+b>>1;if(D.sound.cues[m][0]<n)a=m+1;else b=m}return a};
let sounding=[];
function hush(){for(const s of sounding)try{s.stop()}catch(e){}sounding=[];stopSong()}
function sounds(){if(!api.sound||!ears||!D.sound)return;const C=D.sound.cues;for(;heard<C.length&&C[heard][0]<=clock;heard++){const[n,i,v,w]=C[heard];if(clock-n>12||!buffers[i])continue;
const s=ears.createBufferSource(),q=ears.createGain();s.buffer=buffers[i];s.playbackRate.value=Math.max(.25,Math.min(api.speed,4));q.gain.value=v;s.connect(q);q.connect(out);s.start(ears.currentTime+w/1000/api.speed);sounding.push(s);s.onended=()=>{sounding=sounding.filter(x=>x!==s)}}}
// ---- time: a slow computer skips pictures and keeps the pace, a hidden page waits
let speed=1,isSound=!!(o.sound&&D.sound),music=o.music||0,volume=o.volume??.8;
const wake=()=>{if(on&&(isSound||music>0)){listen();ears.resume();startSong()}};
const api={hasSound:!!D.sound,length:N,start:D.t0,ready,data:D,draw,
get speed(){return speed},set speed(x){speed=x;if(ears)startSong()},get sound(){return isSound},set sound(x){isSound=!!(x&&D.sound);if(D.sound)heard=first(clock);if(out)out.gain.value=isSound?volume:0;wake()},
get volume(){return volume},set volume(x){volume=+x||0;if(out)out.gain.value=isSound?volume:0},
get music(){return music},set music(x){music=+x||0;if(songOut)songOut.gain.value=music;if(music>0&&!songNode)wake();if(music<=0)stopSong()},
setTune(t){tune=t;if(ears)loadSong();else wake()},
get tick(){return k},get playing(){return on},timeAt:n=>D.t0+16*n,tickAt:ms=>Math.max(0,Math.min(N-1,Math.floor((ms-D.t0)/16))),
seek(n){draw(n,0);clock=k;hush();if(D.sound)heard=first(k);if(on&&ears)startSong()},
play(){if(on)return;on=true;if(k>=N-1)k=0;clock=k;if(D.sound)heard=first(k);last=performance.now();wake();requestAnimationFrame(loop);if(o.onState)o.onState(true)},
pause(){if(!on)return;on=false;hush();if(o.onState)o.onState(false)},
destroy(){on=false;dead=true;hush();if(ears)ears.close();document.removeEventListener('visibilitychange',seen);const x=gl.getExtension('WEBGL_lose_context');if(x)x.loseContext()}};
function loop(t){if(!on)return;clock+=Math.max(t-last,0)*speed/16;last=t;if(clock>=N-1){draw(N-1,0);api.pause();return}draw(clock,clock%1);sounds();prepare();requestAnimationFrame(loop)}
const seen=()=>{last=performance.now()};
document.addEventListener('visibilitychange',seen);
v.addEventListener('webglcontextlost',e=>{e.preventDefault()});v.addEventListener('webglcontextrestored',()=>{if(!dead){setup();draw()}});
setup();return api}
