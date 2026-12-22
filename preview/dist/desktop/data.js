'use strict'
const scenarios = [
  {
    name:'4K video export',icon:'film',tag:'Video editing',title:'Video export',date:'Today, 10:32 AM',free:40,
    note:'The media previews grew while the video rendered. Most of that space returned when the export finished.',
    folders:[
      ['Video previews','Projects / Film / Video Previews','Temporary frames used during rendering. Previews can remain while the editor is open. Review the project’s preview settings before clearing them.'],
      ['Media cache','Library / Caches / Media','Working files shared by editing sessions. A larger cache can make the next preview faster.'],
      ['Exports','Movies / Exports','The finished video is here. Keep the original until the final export has been checked.']
    ],
    previous:[0,.3,1,2.3,3.7,4.2,4.4,5.6,8.4,10.8,11.5,11.2,12.7,16.5,18.8,19.6,19.2,22.5,24,22.7,17.5,9.4,5.2,3.1,3],
    next:[0,.3,.7,1.4,2.2,2.5,2.3,3.1,5.1,5.6,5.7,5.2,6.4,8.3,9.1,9.8,9.5,11.6,12.8,11.2,8.5,4.2,3.3,3.1,3],
    split:[[.7,.2],[.56,.25]],end:[[0,.3],[0,.3]],duration:720
  },{
    name:'Production build',icon:'code',tag:'Development',title:'Project build',date:'Yesterday, 3:15 PM',free:26,
    note:'The build cache and intermediate files grew together. The second run reuses more of the existing cache.',
    folders:[
      ['Build cache','Workspace / web / .cache','Intermediate build files. Compare two runs before changing cache settings.'],
      ['Dependencies','Workspace / web / node_modules','Installed packages may share space with a central store. This folder’s size alone cannot predict how much you could recover.'],
      ['Build output','Workspace / web / dist','Compiled output for deployment. Check whether you need it before changing this directory.']
    ],
    previous:[0,.4,1.4,1.6,2.4,2.7,5,6.8,6.5,8,9.6,11.5,10.6,11.4,11.8,14.2,13.9,12.8,10.8,10,8.1,7.7,7.4,7.3,7.2],
    next:[0,.3,.8,1,1.7,2.6,3.2,3.1,4.4,5.4,5,5.2,6.5,6.8,7.5,8.5,9.1,8.8,7.9,6.7,5.5,4.4,4.1,4.1,4.1],
    split:[[.56,.31],[.5,.33]],end:[[3,3.1],[1,2]],duration:480
  },{
    name:'Debug logging',icon:'terminal',tag:'Troubleshooting',title:'Runaway logs',date:'Mon, 9:05 AM',free:22,
    note:'The debug log kept growing after the other folders stabilized. The next run shows the same scenario with log rotation enabled.',
    folders:[
      ['Debug logs','Library / Logs / Debug','Many new entries appeared throughout the recording. Check the logging level and whether the tool supports rotation.'],
      ['Crash reports','Library / Logs / Reports','Diagnostic files created during the session. Check for recurring failures.'],
      ['Temporary files','Library / Temporary','Short-lived files created during a task. A few remained at the end of this sample.']
    ],
    previous:[0,.5,1,1.5,2.5,3.2,3.9,4.6,5.4,6.2,6.9,7.8,8.8,9.9,10.6,11.7,12,12.7,13.8,14.7,15.5,16.5,17.6,18.2,17.8],
    next:[0,.1,.3,.4,.7,.9,.4,.3,.5,.7,.9,.3,.4,.5,.7,.9,.4,.4,.6,.8,.9,.5,.6,.7,.8],
    split:[[.91,.06],[.68,.18]],end:[[16.3,1.1],[.5,.2]],duration:360
  }
]
const $=id=>document.getElementById(id)
const fixed=v=>Number(v).toFixed(1)
const gb=v=>fixed(v)+' GB'
const clock=t=>[Math.floor(t/60),Math.round(t%60)].map(x=>String(x).padStart(2,'0')).join(':')
const palette=['var(--accent)','var(--blue)','var(--violet)']
function fileChanges(item,repeat=false) {
  const run=repeat?1:0,values=repeat?item.next:item.previous
  const peak=Math.max(...values),top=values.indexOf(peak),last=values.at(-1)
  return values.map((n,i)=>{
    const t=i/(values.length-1)
    const f=i<=top?0:Math.min(1,Math.max(0,(peak-n)/(peak-last||1)))
    const pair=item.split[run].map((w,j)=>{
      const mod=i<top?(j===0?.033:-.027)*Math.sin(t*13):0
      return Math.max(0,Math.round(10*((w+mod)*(n-f*last)+item.end[run][j]*f)))
    })
    return [pair[0]/10,pair[1]/10,(Math.round(10*n)-pair[0]-pair[1])/10]
  })
}
function smoothLine(points) {
  let path='M'+points[0].join(' ')
  const slopes=points.slice(1).map(([x,y],i)=>(y-points[i][1])/(x-points[i][0]))
  const tangent=i=>!i?slopes[0]:i===points.length-1?slopes.at(-1):slopes[i-1]*slopes[i]<=0?0:2/(1/slopes[i-1]+1/slopes[i])
  for(let i=1;i<points.length;i++) {
    const [a,b]=points[i-1],[x,y]=points[i],h=(x-a)/3
    path+=' C'+[a+h,b+tangent(i-1)*h,x-h,y-tangent(i)*h,x,y].join(' ')
  }
  return path
}
function spark(arr,ink='var(--accent)'){
  const top=Math.max(...arr,1)
  const p=smoothLine(arr.map((n,i)=>[i*88/(arr.length-1),24-20*n/top]))
  return `<svg class="spark" viewBox="0 0 88 26" aria-hidden="true"><path d="${p} L88 26H0Z" fill="${ink}" opacity=".07"/><path d="${p}" stroke="${ink}" fill="none" stroke-width="1.6"/></svg>`
}
