// A chiptune for the video, synthesized from scratch: 22 bars at 140 bpm, cut to the picture.
import fs from 'fs';
const SR=44100,B=60/140,BAR=4*B,DUR=22*BAR+.6,n=Math.ceil(DUR*SR),L=new Float32Array(n),R=new Float32Array(n);
const hz=m=>440*2**((m-69)/12);let seed=1;const rn=()=>{seed=Math.imul(seed^seed>>>15,0x2c1b3c6d)+0x9e3779b9|0;return((seed>>>0)/2**31)-1};
function tone(t,d,m,v,{w='sq',duty=.5,pan=0,slide=0,dec=6,vib=0}={}){let p=0;const s=Math.round(t*SR),e=Math.min(n,s+Math.round(d*SR));for(let i=Math.max(0,s);i<e;i++){const x=(i-s)/SR,f=hz(m+slide*x/d+(vib?Math.sin(x*35)*vib:0));p=(p+f/SR)%1;
  const o=w=='sq'?(p<duty?1:-1):w=='tri'?4*Math.abs(p-.5)-1:Math.sin(p*6.283);const a=Math.min(1,x*400)*Math.exp(-x*dec)*Math.min(1,(e-i)/200)*v;L[i]+=o*a*(1-pan)*.7;R[i]+=o*a*(1+pan)*.7}}
function noise(t,d,v,{dec=30,hold=1,pan=0}={}){const s=Math.round(t*SR),e=Math.min(n,s+Math.round(d*SR));let h=0;for(let i=Math.max(0,s);i<e;i++){if((i-s)%hold==0)h=rn();const x=(i-s)/SR,a=v*Math.exp(-x*dec);L[i]+=h*a*(1-pan)*.7;R[i]+=h*a*(1+pan)*.7}}
const kick=(t,v=.5)=>{tone(t,.22,52,v,{w:'sin',slide:-26,dec:12});noise(t,.02,.12,{hold:3})},snare=(t,v=.2)=>{noise(t,.16,v,{dec:22,hold:3});tone(t,.08,55,v*.7,{w:'tri',slide:-8,dec:20})},hat=(t,v=.05)=>noise(t,.05,v,{dec:70,pan:.25});
const chords=[[57,60,64],[53,57,60],[60,64,67],[55,59,62]];   // Am F C G
const lead=[[76,0,72,74,76,0,79,76],[74,0,72,69,72,0,0,69],[76,0,79,0,81,79,76,72],[74,76,74,71,67,0,71,74]];
function groove(b,{arp=1,mel=1,drums=1,v=1}={}){const t=b*BAR,c=chords[b%4],root=c[0]-24;
  for(let i=0;i<8;i++){tone(t+i*B/2,B/2*.9,root+(i%2?12:0),.2*v,{w:'tri',dec:3});if(arp)for(const k of[0,1])tone(t+(i+k/2)*B/2,.1,c[(i*2+k)%3]+12,.045*v,{duty:.25,pan:i%2?.5:-.5,dec:16});
    if(mel&&lead[b%4][i])tone(t+i*B/2,B*.55,lead[b%4][i],.085*v,{duty:.25,dec:5,vib:.12});if(drums)hat(t+i*B/2,i%2?.06:.035)}
  if(drums)for(let i=0;i<4;i++)(i%2?snare:kick)(t+i*B)}
// 0-1: a low pulse while the junk piles up
for(let i=0;i<16;i++){tone(i*B/2,B/2*.8,33+(i>11?i-11:0),.22,{w:'tri',dec:4});if(i%2==0)kick(i*B/2,.32)}for(let i=0;i<8;i++)noise(BAR+BAR/2+i*B/4,.06,.03+i*.014,{dec:30,hold:2});
for(let i=0;i<50;i++){const t=-1.5+i*.085+.42;if(t>0)tone(t,.09,45+(i*5)%12,.09,{w:'tri',slide:-9,dec:22,pan:((i*7)%10)/10-.45})}
// 2-3: the monster eats
for(const b of[2,3])groove(b,{arp:0});for(let i=0;i<30;i++){const t=2*BAR-.2+i/9;if(t<4*BAR-.1){noise(t,.07,.13,{dec:35,hold:9});tone(t,.07,i%2?50:57,.12,{duty:.5,slide:-14,dec:20})}}
// 4: typing, then the scan
groove(4,{mel:0,arp:0,drums:0});for(let i=0;i<12;i++){noise(4*BAR+.5+i/14,.02,.12,{dec:150,hold:2});}noise(5*BAR-.03,.05,.2,{dec:80,hold:4});tone(5*BAR-.4,.4,60,.1,{slide:24,dec:1,duty:.25});
for(let b=5;b<11;b++)groove(b,{mel:b>6});for(let i=0;i<46;i++){const p=i/46;tone(5*BAR+6.8+i*.074,.03,72+p*24,.035+p*.02,{duty:.12,dec:30,pan:.3})}
// 11: the number lands
kick(11*BAR,.8);noise(11*BAR,.7,.2,{dec:6,hold:4});for(const[i,m]of[72,76,79,84].entries())tone(11*BAR+i*.07,1.2-i*.07,m,.08,{duty:.25,dec:2.4,vib:.1});tone(11*BAR,1.4,36,.28,{w:'tri',dec:2});for(let i=0;i<3;i++)tone(11*BAR+.3+i*.15,.06,88+i*3,.05,{duty:.12,dec:25});
// 12-18: the agent
for(let b=12;b<19;b++)groove(b,{mel:b>=16,arp:b!=14,v:b<16?.75:1});const A=12*BAR;const keys=(a,k)=>{for(let i=0;i<k;i++)noise(A+a+i/18,.015,.07,{dec:170,hold:2})};keys(.35,21);keys(6.35,23);
for(const a of[1.95,8.05])tone(A+a,.12,79,.06,{duty:.12,dec:12});for(let i=0;i<5;i++)tone(A+3.05+i*.16,.09,72+[0,4,7,12,16][i],.06,{duty:.12,dec:14});
tone(A+4.15,.12,81,.1,{duty:.25,dec:8});tone(A+4.28,.3,86,.1,{duty:.25,dec:6});
for(const[i,m]of[67,72,76,79,84].entries())tone(A+9+i*.075,.35,m,.1,{duty:.25,dec:6});for(let i=0;i<4;i++)noise(A+9.05+i*.143,.06,.1,{dec:35,hold:9});
// 19-21: the end
for(const b of[19,20])groove(b==19?6:7,{v:0});const e=19*BAR;for(const[b,c]of[[0,[60,64,67]],[1,[53,57,60]]]){for(let i=0;i<8;i++){const t=e+b*BAR+i*B/2;tone(t,B*.45,c[0]-24+(i%2?12:0),.2,{w:'tri',dec:3});hat(t,i%2?.06:.03);for(const k of[0,1])tone(t+k*B/4,.1,c[(i*2+k)%3]+12,.05,{duty:.25,pan:i%2?.5:-.5,dec:16})}for(let i=0;i<4;i++)(i%2?snare:kick)(e+b*BAR+i*B)}
[79,0,76,79,84,0,79,0, 81,0,77,81,84,0,83,0].forEach((m,i)=>m&&tone(e+i*B/2,B*.55,m,.09,{duty:.25,dec:5,vib:.12}));kick(e+2*BAR,.7);noise(e+2*BAR,.6,.12,{dec:7,hold:4});for(const m of[48,60,64,67,72,84])tone(e+2*BAR,1.7,m,m<50?.2:.055,{w:m<50?'tri':'sq',duty:.25,dec:1.8});tone(e+2*BAR+1.05,.1,40,.12,{duty:.5,slide:-6,dec:8});
let pk=0;for(let i=0;i<n;i++){L[i]=Math.tanh(L[i]*1.15);R[i]=Math.tanh(R[i]*1.15);pk=Math.max(pk,Math.abs(L[i]),Math.abs(R[i]))}
const b=Buffer.alloc(44+n*4);b.write('RIFF',0);b.writeUInt32LE(36+n*4,4);b.write('WAVEfmt ',8);b.writeUInt32LE(16,16);b.writeUInt16LE(1,20);b.writeUInt16LE(2,22);b.writeUInt32LE(SR,24);b.writeUInt32LE(SR*4,28);b.writeUInt16LE(4,32);b.writeUInt16LE(16,34);b.write('data',36);b.writeUInt32LE(n*4,40);for(let i=0;i<n;i++){b.writeInt16LE(L[i]/pk*30000|0,44+i*4);b.writeInt16LE(R[i]/pk*30000|0,46+i*4)}fs.writeFileSync('music.wav',b);console.log('peak',pk.toFixed(2),'secs',(n/SR).toFixed(1));
