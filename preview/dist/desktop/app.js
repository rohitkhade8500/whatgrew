'use strict'
const params=new URLSearchParams(location.search)
const embedded=params.has('embed')
document.documentElement.classList.toggle('embedded',embedded)
const pageInfo={replay:['activity','Session replay'],library:['history','Recordings'],compare:['compare','Compare'],alerts:['bell','Alerts'],settings:['settings','Settings']}
let library=scenarios.map((x,key)=>({...x,key}))
let item=library[Number(params.get('sample'))]||library[0], page='replay'
let frame=peakAt(),playing=0,sim=0,banner=0,position=0,observer
const pref={dark:true,threshold:8,alerts:true,low:true,reduce:matchMedia('(prefers-reduced-motion: reduce)').matches}
const platforms={windows:'Local Disk (C:)',macos:'Macintosh HD',linux:'Root (/)'}
pref.platform=embedded?'macos':'windows'
function samplePath(label){
 const root={windows:'C:/Users/Demo/',macos:'/Users/Demo/',linux:'/home/demo/'}[pref.platform]
 let path=label.replaceAll(' / ','/')
 if(pref.platform!=='macos')path=path.replace('Movies/','Videos/').replace('Library/Caches/',pref.platform==='windows'?'AppData/Local/Cache/':'.cache/').replace('Library/',pref.platform==='windows'?'AppData/Local/':'.local/state/')
 return pref.platform==='windows'?(root+path).replaceAll('/','\\'):root+path
}
const modal=$('modal')
const safe=s=>String(s).replace(/[&<>"']/g,ch=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[ch]))
const iconBox=(kind,color='var(--accent)')=>`<span class="badge ${kind}" style="--ink:${color}">${ico(kind)}</span>`
const btn=(action,label,icon='',cls='',data='')=>`<button type="button" class="btn ${cls}" data-do="${action}" ${data}>${icon?ico(icon):''}${label}</button>`
const ib=(action,icon,label,cls='')=>`<button type="button" class="ib ${cls}" data-do="${action}" title="${label}" aria-label="${label}">${ico(icon)}</button>`
const stamp=i=>clock(i*item.duration/24)
function peakAt(){return item.previous.indexOf(Math.max(...item.previous))}
function notify(text){
  clearTimeout(banner);$('toast').textContent=text;$('toast').hidden=false
  banner=setTimeout(()=>$('toast').hidden=true,2700)
}
function panel(title,body){
  stopPlay()
  modal.innerHTML=`<div class="between"><h2 id="modal-title">${title}</h2>${ib('close','close','Close dialog')}</div>${body}`
  if(!modal.open)modal.showModal()
}
function themed(){
 document.documentElement.classList.toggle('light',!pref.dark)
 $('theme').innerHTML=ico(pref.dark?'sun':'moon')
 $('theme').title=pref.dark?'Use light appearance':'Use dark appearance'
}
function nav(){
  const n=alerts().length
  $('sections').innerHTML=Object.entries(pageInfo).slice(0,4).map(([key,[icon,label]])=>`<button class="sideitem ${key===page?'current':''}" data-do="${key}" ${key===page?'aria-current="page"':''}>${ico(icon)}${label}${key==='alerts'&&n?'<small>'+n+'</small>':''}</button>`).join('')
  $('sidebar').querySelector('[data-do=settings]').classList.toggle('current',page==='settings')
  $('recent').innerHTML=library.slice(0,4).map(x=>`<button class="sideitem ${x===item?'chosen':''}" data-do="open" data-key="${x.key}">${ico(x.icon)}<span class="ell">${safe(x.name)}</span></button>`).join('')
  $('crumb').innerHTML=`<span>Workspace</span>${ico('right')}<b>${pageInfo[page][1]}</b>`
  $('drive').innerHTML=`<div class="row">${ico('disk')}${platforms[pref.platform]}</div><div class="track"><span id="used" style="display:block"></span></div><div class="muted" id="available"></div>`
  updateFree(item.previous.at(-1))
}
function updateFree(n){
  const free=item.free-n
  $('available').textContent=gb(free)+' free of 512 GB'
  $('used').style.width=100-free/512*100+'%'
}
const header=(title,subtitle,buttons='')=>`<div class="titleline"><div><h1>${title}</h1>${subtitle}</div><div class="group">${buttons}</div></div>`
function go(next,keep=false){
  stopPlay()
  if(observer)observer.disconnect()
  if(modal.open)modal.close()
  menu(false)
  page=next
  if(!keep)frame=peakAt()
  nav()
  const views={replay:replayView,compare:compareView,library:libraryView,settings:settingsView,alerts:alertsView}
  $('screen').innerHTML=views[page]()
  if($('chart'))initPlot()
  if(!embedded&&!keep)window.scrollTo(0,0)
}
function menu(show){$('sidebar').classList.toggle('open',show);$('shade').hidden=!show}
function meta(x){return `<div class="meta">${x.date} · ${clock(x.duration)} · ${platforms[pref.platform]}</div>`}
function stat(icon,title,value,color){return `<div class="stat" style="--ink:${color}"><div class="statlabel">${ico(icon)}${title}</div><strong>${fixed(value)} <em>GB</em></strong></div>`}
function plotBox(compare=false){
 const peak=Math.max(...item.previous),end=item.previous.at(-1)
 return `<section class="box graphbox" aria-label="Space used during the recording">
 ${compare?'<div class="comparison-key"><span>Original run</span><span>Repeat run</span></div>':
 '<div class="stats">'+stat('peak','Peak usage',peak,palette[0])+stat('returned','Returned',peak-end,palette[1])+stat('disk','Still used',end,palette[2])+'</div>'}
 <div id="chart" aria-label="Additional disk space used over time"></div>
 <div class="transport">
   <button type="button" class="ib play" id="play" data-do="play" aria-label="Play replay">${ico('play')}</button>
   <span class="mono" id="time"></span>
   <input type="range" min="0" max="24" step="1" aria-label="Recording time" id="scrub">
   <div class="segment"><button type="button" data-do="peak" id="peak">Peak</button><button type="button" data-do="end" id="end">Finish</button></div>
 </div></section>`
}
function replayView(){
 return header(safe(item.name),meta(item),btn('compare','Compare','compare','quiet')+btn('share','Share report','share'))+
  plotBox()+`<div class="between sectiontitle"><h2>Folder changes <span id="moment" class="muted"></span></h2><span class="mono" id="total"></span></div>
  <section class="box"><div class="listrow head"><span>Folder</span><span>Activity</span><span class="num">Change</span><span class="num">Share</span><span></span></div><div id="folders"></div></section>
  <p class="caption">${item.note} <button data-do="info">About the data</button></p>`
}
function showFolders(){
 const changes=fileChanges(item),total=item.previous[frame]
 $('moment').textContent='at '+stamp(frame)
 $('total').textContent='+'+gb(total)
 $('folders').innerHTML=item.folders.map((f,j)=>{
    const n=changes[frame][j],pct=total?100*n/total:0
    return `<button class="listrow" data-do="folder" data-index="${j}">
      <span class="nd">${iconBox('folder',palette[j])}<span class="ell">${f[0]}</span></span>
      ${spark(changes.map(m=>m[j]),palette[j])}
      <span class="num">+${gb(n)}</span>
      <span class="share"><span class="track"><span style="background:${palette[j]};width:${pct}%"></span></span><small>${Math.round(pct)}%</small></span>
      ${ico('right')}</button>`
 }).join('')
}
function initPlot(){
 const host=$('chart')
 function draw(){
   const w=host.clientWidth,h=host.clientHeight
   if(!w||!h)return
   const top=32,bottom=h-30,lo=w<500?42:54,hi=w-10
   const max=Math.max(...item.previous,...item.next)
   const limit=Math.ceil(max/4)*4
   const X=i=>lo+(hi-lo)*i/24,Y=y=>top+(bottom-top)*(1-y/limit)
   const path=values=>smoothLine(values.map((y,i)=>[X(i),Y(y)]))
   const line=path(item.previous)
   let grid=''
   for(let i=0;i<=4;i++){
     const y=Y(i*limit/4)
     grid+=`<line x1="${lo}" x2="${hi}" y1="${y}" y2="${y}" stroke="var(--border)" stroke-dasharray="${i?'3 4':'0'}"/>
       <text class="plotlabel" text-anchor="end" x="${lo-10}" y="${y+4}">${i*limit/4}${w>470?' GB':''}</text>`
   }
   for(let i=0;i<=24;i+=w<490?8:4)grid+=`<text class="plotlabel" text-anchor="${!i?'start':i===24?'end':'middle'}" x="${X(i)}" y="${h-8}">${stamp(i)}</text>`
   host.innerHTML=`<svg width="${w}" height="${h}" aria-hidden="true">
    <defs>
     <linearGradient id="haze" x1="0%" y1="0%" x2="0%" y2="100%"><stop stop-color="var(--accent)" stop-opacity=".27"/><stop offset="1" stop-color="var(--accent)" stop-opacity=".015"/></linearGradient>
    </defs>
    ${grid}
    <path d="${line} L${hi},${bottom} H${lo}Z" fill="url(#haze)"/>
    <path d="${line}" stroke="var(--accent)" stroke-linecap="round" stroke-width="2.7" fill="none"/>
    ${page==='compare'?'<path fill="none" stroke="var(--blue)" stroke-width="2.3" stroke-dasharray="5 5" d="'+path(item.next)+'"/>':''}
    <g id="cross"></g></svg><div id="tip" class="tip"></div>`
   const pick=e=>Math.max(0,Math.min(24,Math.round(24*(e.clientX-host.getBoundingClientRect().left-lo)/(hi-lo))))
   host.onpointerdown=e=>{stopPlay();host.setPointerCapture(e.pointerId);setFrame(pick(e))}
   host.onpointermove=e=>{if(host.hasPointerCapture(e.pointerId))setFrame(pick(e));else if(e.pointerType==='mouse'&&!playing)position(pick(e))}
   host.onpointerleave=()=>position(frame)
   position=i=>{
     const x=X(i),y=Y(item.previous[i])
     $('cross').innerHTML=`<line x1="${x}" x2="${x}" y1="${y+6}" y2="${bottom}" stroke="var(--accent)" stroke-opacity=".78" stroke-dasharray="4 4"/>
       <circle cx="${x}" cy="${y}" r="11" fill="var(--accent)" opacity=".16"/>
       <circle cx="${x}" cy="${y}" r="5" stroke="var(--panel)" stroke-width="2" fill="var(--accent)"/>
       ${page==='compare'?'<circle cx="'+x+'" cy="'+Y(item.next[i])+'" r="4" fill="var(--blue)"/>':''}`
     const tip=$('tip')
     tip.innerHTML=`<span>${stamp(i)}</span><strong>+${gb(item.previous[i])}</strong>${page==='compare'?'<b style="color:var(--blue)">'+gb(item.next[i])+'</b>':''}`
     const tw=tip.offsetWidth
     tip.style.left=Math.max(0,Math.min(w-tw,x+(x>lo+(hi-lo)*.63?-tw-14:14)))+'px'
     tip.style.top=Math.max(-3,Math.min(bottom-32,y-32))+'px'
   }
   setFrame(frame)
 }
 draw()
 observer=new ResizeObserver(draw);observer.observe(host)
 $('scrub').oninput=e=>{stopPlay();setFrame(Number(e.target.value))}
}
function setFrame(i){
 frame=i
 $('scrub').value=i;$('scrub').style.setProperty('--value',(i/24*100)+'%')
 $('scrub').setAttribute('aria-valuetext',stamp(i)+' · '+gb(item.previous[i]))
 $('time').innerHTML=stamp(i)+' <span class="muted">/ '+stamp(24)+'</span>'
 for(const id of ['peak','end']){
    const on=i===(id==='peak'?peakAt():24)
    $(id).classList.toggle('on',on);$(id).setAttribute('aria-pressed',on)
 }
 position(i)
 updateFree(item.previous[i])
 if(page==='replay')showFolders()
 if(page==='compare')$('moment').textContent='at '+stamp(i)+'    '+gb(item.previous[i])+' vs '+gb(item.next[i])
}
function stopPlay(){
 clearInterval(playing);playing=0
 if($('play')){$('play').innerHTML=ico('play');$('play').setAttribute('aria-label','Play replay')}
}
function play(fromStart=false){
 if(playing&&!fromStart)return stopPlay()
 stopPlay()
 if(frame===24||fromStart||frame===peakAt())setFrame(0)
 $('play').innerHTML=ico('pause');$('play').setAttribute('aria-label','Pause replay')
 playing=setInterval(()=>{setFrame(frame+1);if(frame>=24)stopPlay()},310)
}
function compareView(){
 const a=item.previous,b=item.next
 const m1=Math.max(...a),m2=Math.max(...b)
 const diff=m1-m2
 const row=(label,one,two)=>`<div class="comparegrid"><span>${label}</span><span>${gb(one)}</span><span>${gb(two)}</span><span class="${one>two?'good':''}">${one>two?'−'+gb(one-two):one===two?'Same':'+'+gb(two-one)}</span></div>`
 return header('Compare runs',`<p>${safe(item.name)} · Two sample runs</p>`,btn('choose','Change task','sliders')+btn('share','Share report','share'))+
  plotBox(true)+`<div class="between sectiontitle"><h2>Run summary <span class="muted" id="moment"></span></h2></div>
   <div class="box"><div class="comparegrid"><span>Measure</span><span>Original</span><span>Repeat</span><span>Change</span></div>
   ${row('Peak usage',m1,m2)}${row('Still used',a.at(-1),b.at(-1))}${row('Lowest free',item.free-m1,item.free-m2)}</div>
   <p class="caption">The repeat run used ${gb(diff)} less space at its peak, a ${Math.round(diff*100/m1)}% reduction. These are two simulated runs of the same task.</p>
   <h2 class="sectiontitle">Folders at each run’s peak</h2>
   <div class="box"><div class="comparegrid"><span>Folder</span><span>${stamp(peakAt())}</span><span>${stamp(b.indexOf(m2))}</span><span>Change</span></div>
   ${item.folders.map(([category],j)=>row(category,fileChanges(item)[peakAt()][j],fileChanges(item,true)[b.indexOf(m2)][j])).join('')}</div>`
}
function sessionRow(x){return `<button class="recordrow" data-do="open" data-key="${x.key}">
  <span class="nd">${iconBox(x.icon,palette[scenarios.findIndex(y=>y.title===x.title)])}<span class="ell"><b>${safe(x.name)}</b><p>${x.date} · ${clock(x.duration)}</p></span></span>
  <span class="num">${gb(Math.max(...x.previous))}<p>Peak usage</p></span>${spark(x.previous)}${ico('right')}</button>`}
function libraryView(){
 return header('Recordings','<p>Sample sessions and your simulated recordings from this visit.</p>',btn('new','New recording','record','main'))+
 `<label class="field">Find a recording<input type="search" id="search" placeholder="Search by name or activity"></label><div class="box" id="saved">${library.map(sessionRow).join('')}</div>`
}
function alerts(){
 const notices=[]
 library.forEach(x=>{
   const peak=Math.max(...x.previous)
   if(pref.low&&x.free-peak<10)notices.push([x,'Low free space',gb(x.free-peak)+' available at the lowest point.'])
   if(pref.alerts&&peak>=pref.threshold)notices.push([x,'Growth threshold reached',gb(peak)+' of extra space used at peak.'])
 })
 return notices
}
function alertsView(){
 const list=alerts()
 return header('Alerts','<p>Applied to sample sessions in this preview.</p>',btn('settings','Alert settings','settings'))+'<div class="box">'+(list.length?list.map(([x,label,detail])=>`<button class="recordrow" data-do="open" data-key="${x.key}"><span class="nd">${iconBox('bell','var(--amber)')}<span><b>${label}</b><p>${safe(x.name)} · ${detail}</p></span></span>${ico('right')}</button>`).join(''):'<div class="summary">No alerts match your current settings.</div>')+'</div>'
}
function selectField(id,options,value){
 return `<span class="select"><select id="${id}">${options.map(([v,label])=>'<option value="'+v+'" '+(v===value?'selected':'')+'>'+safe(label)+'</option>').join('')}</select>${ico('down')}</span>`
}
function settingsView(){
 const toggle=(id,title,subtitle)=>`<label class="setting"><span><b>${title}</b><p>${subtitle}</p></span><input type="checkbox" class="switch" data-flag="${id}" ${pref[id]?'checked':''}></label>`
 return header('Settings','<p>Changes apply to this preview until the page reloads.</p>')+
 `<div class="box">
 <label class="setting"><span><b>Preview platform</b><p>Change the sample drive label and folder paths.</p></span>${selectField('platform-choice',[['windows','Windows'],['macos','macOS'],['linux','Linux']],pref.platform)}</label>
 ${toggle('dark','Dark appearance','Switch between light and dark themes.')}
 ${toggle('reduce','Reduce motion','Skip the animated recording simulation.')}</div>
 <h2 class="sectiontitle">Sample alerts</h2><div class="box">
 ${toggle('alerts','Growth alerts','Show sessions that crossed your growth threshold.')}
 <label class="setting"><span><b>Growth threshold</b><p>Additional space used during a recording.</p></span>${selectField('threshold',[4,8,16,20,32].map(v=>[v,v+' GB']),pref.threshold)}</label>
 ${toggle('low','Low space warnings','Show sessions that fell below 10 GB available.')}</div>
 <h2 class="sectiontitle">Privacy</h2><div class="box summary"><strong>Sample data only</strong><p>This browser preview simulates recordings. It has no access to your drive, reads no files and sends no system notifications. Reports stay on this device unless you share them yourself.</p></div>`
}
function taskDialog(create){
 const options=scenarios.map((x,i)=>[i,x.title])
 panel(create?'New recording':'Compare a task',`<p>${create?'Try a simulated capture using a sample workload. Nothing on your device is scanned.':'Select an example with an original and a repeat run.'}</p>
 <form id="task-form"><label class="field">Sample activity${selectField('task',options,Math.max(0,scenarios.findIndex(s=>s.title===item.title)))}</label>
 ${create?'<label class="field">Recording name<input id="custom-name" maxlength="55" placeholder="Optional name" autocomplete="off"></label>':''}
 <div class="group">${btn('close','Cancel')}<button type="submit" class="btn main">${create?'Start simulation':'Compare runs'}</button></div></form>`)
 $('task-form').onsubmit=e=>{
   e.preventDefault()
   const template=scenarios[Number($('task').value)]
   if(create)simulate(template,$('custom-name').value.trim()||template.name+' · Demo')
   else{item=library.find(x=>x.key===Number($('task').value));go('compare')}
 }
}
function simulate(source,name){
 let i=0
 const done=()=>{
   clearInterval(sim);sim=0
   item={...source,name,date:'Just now',key:library.length}
   library.unshift(item);go('replay');notify('Simulation complete · Opened at peak usage')
 }
 if(pref.reduce)return done()
 panel('Recording sample activity',`<p>${safe(name)} · Accelerated simulation</p><div class="largeNum" id="counter">0.0 GB</div><div id="record-progress" class="track"><span></span></div><div class="between"><span class="muted">Additional space used</span><span class="mono" id="record-time">00:00</span></div><div class="group">${btn('close','Cancel')}${btn('finish','Skip to result','skip','main')}</div>`)
 modal.querySelector('[data-do=finish]').onclick=done
 sim=setInterval(()=>{
   if(!modal.open||!$('counter')){clearInterval(sim);return}
   i++
   $('counter').textContent=gb(source.previous[i])
   $('record-time').textContent=clock(i*source.duration/24)
   $('record-progress').firstElementChild.style.width=100*i/24+'%'
   if(i===24)done()
 },180)
}
function share(){
 const run=item.previous,m=Math.max(...run)
 const lines=['# WhatGrew · Sample report','','Generated from simulated data','Activity type — '+item.title,'Duration — '+stamp(24),'Peak additional usage — '+gb(m)+' at '+stamp(peakAt()),'Space returned — '+gb(m-run.at(-1)),'Still used — '+gb(run.at(-1)),'Lowest available space — '+gb(item.free-m)]
 if(page==='compare')lines.push('','Repeat peak — '+gb(Math.max(...item.next)),'Repeat still used — '+gb(item.next.at(-1)))
 else lines.push('','At '+stamp(frame),...item.folders.map((f,i)=>'- '+f[0]+' · '+gb(fileChanges(item)[frame][i])))
 panel('Share report',`<p>Review the sample Markdown report. Local paths and custom recording names are excluded.</p><textarea rows="11" aria-label="Report preview" readonly>${safe(lines.join('\n'))}</textarea>
 <div class="group">${btn('save','Save .md','file')}${btn('copy','Copy report','copy','main')}</div><p id="copied" role="status"></p>`)
}
async function copyReport(){
 const field=modal.querySelector('textarea')
 let ok=false
 try{await navigator.clipboard.writeText(field.value);ok=true}catch{field.select();try{ok=document.execCommand('copy')}catch{}}
 if($('copied'))$('copied').textContent=ok?'Report copied to clipboard.':'Report selected. Use your device’s copy command.'
}
function saveReport(){
 const a=document.createElement('a')
 a.download='whatgrew-sample.md'
 a.href=URL.createObjectURL(new Blob([modal.querySelector('textarea').value],{type:'text/markdown'}))
 a.click();setTimeout(()=>URL.revokeObjectURL(a.href),5000)
}
function folderInfo(j){
 const f=item.folders[j],rows=fileChanges(item).map(r=>r[j])
 panel(f[0],`<div class="mono muted">${safe(samplePath(f[1]))}</div><p>${f[2]}</p>
 <div class="setting"><b>At ${stamp(frame)}</b><b>+${gb(rows[frame])}</b></div>
 <div class="setting"><span>Peak change</span><b>+${gb(Math.max(...rows))}</b></div>
 <div class="setting"><span>At finish</span><b>+${gb(rows.at(-1))}</b></div>
 <div class="group">${btn('close','Close')}${btn('jump','Jump to folder peak','peak','main','data-frame="'+rows.indexOf(Math.max(...rows))+'"')}</div>`)
}
function about(){
 panel('About this preview',`<p>WhatGrew shows how the available space on a drive changes during a task. This design uses simulated data for three example workloads.</p>
 <div class="setting"><div><b>Peak usage</b><p>The largest observed drop in free space from the start.</p></div></div>
 <div class="setting"><div><b>Returned</b><p>Space that became available again after the lowest point.</p></div></div>
 <div class="setting"><div><b>Still used</b><p>The difference between the start and finish. Folder changes are shown as examples. A real drive can also be affected by unrelated apps.</p></div></div>
 <div class="group">${btn('close','Got it','','main')}</div>`)
}
$('shade').onclick=()=>menu(false)
modal.addEventListener('close',()=>{if(!modal.open){clearInterval(sim);sim=0}})
modal.addEventListener('click',e=>{if(e.target===modal){const r=modal.getBoundingClientRect();if(e.clientX<r.left||e.clientX>r.right||e.clientY<r.top||e.clientY>r.bottom)modal.close()}})
document.addEventListener('click',e=>{
 const el=e.target.closest('[data-do]')
 if(!el)return
 const a=el.dataset.do
 if(pageInfo[a])return go(a)
 const handlers={
  menu:()=>menu(!$('sidebar').classList.contains('open')),close:()=>modal.close(),
  open:()=>{item=library.find(x=>x.key===Number(el.dataset.key));go('replay')},
  theme:()=>{pref.dark=!pref.dark;themed();const field=document.querySelector('[data-flag="dark"]');if(field)field.checked=pref.dark},
  info:about,share,save:saveReport,copy:copyReport,folder:()=>folderInfo(Number(el.dataset.index)),
  new:()=>taskDialog(true),choose:()=>taskDialog(false),
  play:()=>play(),peak:()=>{stopPlay();setFrame(peakAt())},end:()=>{stopPlay();setFrame(24)},
  jump:()=>{modal.close();setFrame(Number(el.dataset.frame))}
 }
 if(handlers[a])handlers[a]()
})
document.addEventListener('change',e=>{
 const flag=e.target.dataset.flag
 if(flag){pref[flag]=e.target.checked;themed();nav()}
 if(e.target.id==='threshold'){pref.threshold=Number(e.target.value);nav()}
 if(e.target.id==='platform-choice'){pref.platform=e.target.value;nav();notify('Sample drive updated · '+platforms[pref.platform])}
})
document.addEventListener('input',e=>{
 if(e.target.id!=='search')return
 const match=library.filter(x=>(x.name+' '+x.title).toLowerCase().includes(e.target.value.trim().toLowerCase()))
 $('saved').innerHTML=match.map(sessionRow).join('')||'<div class="summary muted">No matching sessions.</div>'
})
document.addEventListener('keydown',e=>{
 if(modal.open)return
 if(e.key==='Escape')menu(false)
 if(e.target.closest('input,button,a,select,textarea')||!$('chart'))return
 if(e.code==='Space'){e.preventDefault();play()}
 if(['ArrowLeft','ArrowRight'].includes(e.key)){e.preventDefault();stopPlay();setFrame(Math.max(0,Math.min(24,frame+(e.key==='ArrowLeft'?-1:1))))}
})
if(embedded)window.addEventListener('message',e=>{
 if(e.source!==window.parent||!['watch','reset'].includes(e.data?.action))return
 if(modal.open)modal.close()
 item=library.find(x=>x.key===0);go('replay')
 if(e.data.action==='watch')play(true)
})
putIcons()
themed()
go(Object.hasOwn(pageInfo,params.get('view'))?params.get('view'):'replay')
