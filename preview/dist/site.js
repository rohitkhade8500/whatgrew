'use strict'
putIcons()
const byId=id=>document.getElementById(id)
const desktop=byId('desktop')
const platform=byId('platforms')
const nav=byId('navigation')
const hamburger=byId('hamburger')
function menu(on){
 hamburger.setAttribute('aria-expanded',on)
 hamburger.innerHTML=ico(on?'close':'menu')
 nav.classList.toggle('open',on)
}
hamburger.onclick=()=>menu(!nav.classList.contains('open'))
document.addEventListener('click',e=>{if(!hamburger.contains(e.target))menu(false)})
document.addEventListener('keydown',e=>{if(e.key==='Escape')menu(false)})
byId('platform').onclick=()=>platform.showModal()
platform.onclick=e=>{
 const box=platform.getBoundingClientRect()
 if(e.clientX<box.left||e.clientX>box.right||e.clientY<box.top||e.clientY>box.bottom)platform.close()
}
const examples=[
 ['4K video export',24,3,'21 GB returned after the peak. A scan at the finish would only show the remaining 3 GB.'],
 ['Production build',14.2,7.2,'The next sample build peaks at 9.1 GB. Compare both runs to see what changed in the build cache.'],
 ['Debug logging',18.2,17.8,'Almost none of the space came back. In this sample, debug logs account for 16.3 GB at the finish.']
]
function example(index){
 document.querySelectorAll('[data-case]').forEach(b=>b.setAttribute('aria-pressed',Number(b.dataset.case)===index))
 const [name,peak,remaining,text]=examples[index]
 byId('storyname').textContent=name
 byId('comparebars').innerHTML=[['Peak usage',peak],['Still used at finish',remaining]].map(([label,value])=>`<div class="barline"><span>${label}</span><b>${value} GB</b></div><div class="rail"><span style="width:${value/peak*100}%"></span></div>`).join('')
 byId('takeaway').textContent=text
 byId('trycase').href='desktop/index.html?sample='+index+(index===1?'&view=compare':'')
}
document.querySelectorAll('[data-case]').forEach(b=>b.onclick=()=>example(Number(b.dataset.case)))
example(0)
let pending
byId('watch').onclick=()=>{
 byId('demo').scrollIntoView({block:'start'})
 clearTimeout(pending)
 pending=setTimeout(()=>desktop.contentWindow.postMessage({action:'watch'},'*'),matchMedia('(prefers-reduced-motion:reduce)').matches?10:580)
}
function resizeDemo(){
 const box=byId('device'),w=box.clientWidth
 const view=w<570?w:Math.max(1080,w)
 const height=w<570?913:846
 const scale=w/view
 desktop.style.width=view+'px'
 desktop.style.height=height+'px'
 desktop.style.transform='scale('+scale+')'
 box.style.height=Math.ceil(height*scale)+'px'
}
resizeDemo()
new ResizeObserver(resizeDemo).observe(byId('device'))

// The two ridgelines trace the rise and fall of the sample recording.
const canvas=byId('terrain'),ctx=canvas.getContext('2d')
let seed=784
function random(){seed=(seed*16807)%2147483647;return seed/2147483647}
function drawTerrain(){
 if(!ctx)return
 seed=784
 const w=canvas.clientWidth,h=canvas.clientHeight,dpr=Math.min(2,window.devicePixelRatio||1)
 const narrow=w<750
 canvas.width=Math.round(w*dpr);canvas.height=Math.round(h*dpr)
 ctx.setTransform(dpr,0,0,dpr,0,0)
 const anchor=byId('demo').offsetTop
 const glow=(x,y,r,col)=>{
    const g=ctx.createRadialGradient(x,y,0,x,y,r)
    g.addColorStop(0,col);g.addColorStop(1,'rgba(0,0,0,0)')
    ctx.fillStyle=g;ctx.fillRect(x-r,y-r,r*2,r*2)
 }
 const bell=(n,center,width)=>Math.exp(-(((n-center)/width)**2))
 for(let side=0;side<2;side++){
   ctx.save()
   if(side){ctx.translate(w,0);ctx.scale(-1,1)}
   const rise=narrow?135:Math.min(320,w*.205)
   const base=anchor+(narrow?50:15)
   const extent=w*(narrow?.65:.55)
   glow(w*.06,base-rise*.68,Math.min(470,w*.35),side?'#09736646':'#0e8c6850')
   function point(x,p){
     const u=x/extent, t=u+p*(side?-.18:.19)
     const hill=side?(.83*bell(t,.17,.147)+.45*bell(t,.41,.122)+.5*bell(t,-.10,.18)):(.68*bell(t,.10,.19)+.39*bell(t,.31,.108)+.27*bell(t,-.18,.12))
     const ridge=Math.sin(t*21+p*2.8+side)*.03+Math.sin(u*15-p*3.4)*.055
     return base+rise*(.12+1.15*p-(hill+ridge)*(1-p*.4)-.23*Math.cos(p*5.1+u*4.2))
   }
   const rows=narrow?49:78
   for(let i=0;i<rows;i++){
     const p=i/(rows-1),g=ctx.createLinearGradient(0,0,extent,0)
     const f=(.19+.64*Math.exp(-p*5)+.24*bell(p,.38,.11))*(narrow?.68:.9)
     const col=side?'69,219,196':'95,242,185'
     g.addColorStop(0,'rgba('+col+','+f*.56+')')
     g.addColorStop(.17,'rgba('+col+','+f*.76+')')
     g.addColorStop(.47,'rgba('+col+','+f*.4+')')
     g.addColorStop(.88,'rgba('+col+',0)')
     ctx.beginPath()
     for(let x=0;x<=extent;x+=2)ctx.lineTo(x,point(x,p))
     ctx.strokeStyle=g;ctx.lineWidth=i===0?1.1:.68;ctx.stroke()
   }
   for(let i=0;i<(narrow?75:380);i++){
      const u=random()*.68,x=extent*u,y=point(x,0)-random()**2*185
      const alpha=(.12+random()*.68)*(1-u*.92)
      ctx.fillStyle='rgba(126,255,214,'+alpha+')'
      const r=random()**4*1.15+.31
      ctx.beginPath();ctx.arc(x,y,r,0,Math.PI*2);ctx.fill()
   }
   ctx.restore()
 }
}
drawTerrain()
let scheduled
function resizeArt(){cancelAnimationFrame(scheduled);scheduled=requestAnimationFrame(drawTerrain)}
new ResizeObserver(resizeArt).observe(document.querySelector('.hero'))
window.addEventListener('resize',resizeArt)
document.fonts.ready.then(resizeArt)
