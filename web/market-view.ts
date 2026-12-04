type Bar={time:string;offset?:number;price?:number|null;open?:number|null;high?:number|null;low?:number|null;close?:number|null;volume:number|null;amount:number|null;unmatched?:number|null;side?:string};
type PriceScale={values:number[];reference:number|null};
type Market={reference_price?:number|null;day:string;symbol:string;auction?:Bar[];minute?:Bar[];daily?:Bar[];dates?:string[];adjusted?:boolean;warnings:string[]};
const ns='http://www.w3.org/2000/svg';
const display=(v:number|null|undefined)=>v==null?'—':v.toLocaleString('zh-CN',{maximumFractionDigits:3});
function node<K extends keyof HTMLElementTagNameMap>(tag:K,text='',className=''){const n=document.createElement(tag);n.textContent=text;n.className=className;return n;}
function svgNode(tag:string,attrs:Record<string,string|number>,text=''){const n=document.createElementNS(ns,tag);for(const [k,v] of Object.entries(attrs))n.setAttribute(k,String(v));n.textContent=text;return n;}
const cache=new Map<string,Market>();
let active:HTMLDialogElement|null=null;
export function openMarket(run:string,symbol:string,name:string,day:string){
 active?.close();
 const dialog=document.createElement('dialog');active=dialog;dialog.className='market-dialog';
 const head=node('header'),title=node('strong',symbol+(name?' '+name:'')+' · '+day),close=node('button','×');close.ariaLabel='关闭行情';close.onclick=()=>dialog.close();head.append(title,close);
 const toolbar=node('nav'),intraday=node('button','当日分时与竞价'),daily=node('button','日 K'),retry=node('button','重新加载');
 const note=node('span','');toolbar.append(intraday,daily,note,retry);
 const warnings=node('div','','market-warnings'),body=node('div','','market-body');
 dialog.append(head,toolbar,warnings,body);document.body.append(dialog);dialog.showModal();
 let request=0,view:'intraday'|'daily'='intraday';
 let cleanup:Array<()=>void>=[];
 function clear(){cleanup.forEach(fn=>fn());cleanup=[];body.replaceChildren();}
 dialog.addEventListener('close',()=>{++request;clear();dialog.remove();if(active===dialog)active=null;});
 dialog.addEventListener('click',e=>{if(e.target===dialog){const r=dialog.getBoundingClientRect();if(e.clientX<r.left||e.clientX>r.right||e.clientY<r.top||e.clientY>r.bottom)dialog.close();}});
 async function load(force=false){
  const serial=++request,key=[run,symbol,day,view].join('|');clear();
  intraday.setAttribute('aria-pressed',String(view==='intraday'));daily.setAttribute('aria-pressed',String(view==='daily'));
  note.textContent=view==='daily'?'所选日前后各 30 个交易日':'竞价原始快照 · 分钟线按结束时间显示';
  warnings.textContent='';body.classList.toggle('market-intraday',view==='intraday');body.append(node('div','正在读取行情…','market-empty'));
  try{
   let data=force?undefined:cache.get(key);
   if(!data){const response=await fetch('/api/factor-runs/'+encodeURIComponent(run)+'/market?'+new URLSearchParams({symbol,day,view}));
    const payload=await response.json();if(!response.ok)throw new Error(payload.detail||'行情读取失败');data=payload as Market;
    if(!data.warnings.length){cache.set(key,data);if(cache.size>12)cache.delete(cache.keys().next().value!);}
   }
   if(serial!==request||!dialog.open)return;clear();warnings.textContent=data.warnings.join('；');
   if(view==='daily'){note.textContent='前后各 30 个交易日 · '+(data.adjusted?'以所选日为基准复权':'不复权');add('日 K',data.daily||[],'daily',data.dates);}
   else {
    const reference=data.reference_price&&data.reference_price>0?data.reference_price:null;
    const prices=[...(data.auction||[]).map(r=>r.price),...(data.minute||[]).flatMap(r=>[r.open,r.high,r.low,r.close]),reference].filter((v):v is number=>v!=null&&Number.isFinite(v));
    const scale:PriceScale={values:prices,reference};
    note.textContent='不复权 · 共用价格轴'+(reference?' · 昨收 '+display(reference)+' 元':' · 昨收缺失');
    add('集合竞价 · 09:15—09:25',data.auction||[],'auction',undefined,scale);add('盘中分钟走势',data.minute||[],'minute',undefined,scale);
   }
  }catch(e){if(serial===request&&dialog.open){clear();body.append(node('div',e instanceof Error?e.message:String(e),'market-empty'));}}
 }
 function add(title:string,rows:Bar[],kind:'auction'|'minute'|'daily',dates?:string[],scale?:PriceScale){
  const section=node('section'),header=node('h3',title),chart=node('div','','market-chart');
  section.append(header,chart);body.append(section);
  if(!rows.length){chart.append(node('div','暂无该时段行情数据','market-empty'));return;}
  cleanup.push(drawChart(chart,rows,kind,day,dates,scale));
 }
 intraday.onclick=()=>{view='intraday';void load();};daily.onclick=()=>{view='daily';void load();};retry.onclick=()=>void load(true);
 void load();
}
function drawChart(host:HTMLElement,rows:Bar[],kind:'auction'|'minute'|'daily',day:string,dates?:string[],scale?:PriceScale){
 const tip=node('div','','market-tooltip');tip.hidden=true;
 const observer=new ResizeObserver(render);observer.observe(host);
 function render(){
  const width=Math.max(host.clientWidth,260),height=Math.max(host.clientHeight,220),left=66,right=scale?.reference?68:16,top=24,bottom=height-30,plotWidth=width-left-right;
  const auction=kind==='auction';
  const priceTop=top,priceBottom=Math.round(height*.67),volumeTop=priceBottom+30,volumeHeight=bottom-volumeTop;
  host.replaceChildren();const svg=svgNode('svg',{viewBox:`0 0 ${width} ${height}`,width:'100%',height:'100%','aria-label':kind==='daily'?'日K及成交量':'价格与数量走势',role:'img'});host.append(svg,tip);
  const append=(tag:string,attrs:Record<string,string|number>,text='')=>{const n=svgNode(tag,attrs,text);svg.append(n);return n;};
  const slots=dates||rows.map(r=>r.time);
  const minuteOffset=(s:string)=>{const [h,m]=s.split(':').map(Number);return h*60+m-(h>=13?90:0)-570;};
  const coord=(r:Bar)=>kind==='auction'?(r.offset!-33300)/600:kind==='minute'?(minuteOffset(r.time)-.5)/240:(slots.indexOf(r.time)+.5)/slots.length;
  const x=(r:Bar)=>left+coord(r)*plotWidth;
  const value=(r:Bar)=>kind==='auction'?r.price:r.close;
  const values=rows.flatMap(r=>kind==='daily'?[r.high,r.low]:[value(r)]).filter((v):v is number=>v!=null&&Number.isFinite(v));
  if(!values.length){host.replaceChildren(node('div','没有有效价格数据','market-empty'));return;}
  const shared=scale?.values.length?scale.values:values;
  let lo=Math.min(...shared),hi=Math.max(...shared);const padding=Math.max((hi-lo)*.08,Math.abs(hi)*.001,.001);lo-=padding;hi+=padding;
  const reference=scale?.reference;
  const percent=(v:number)=>{const p=(v/reference!-1)*100;return (p>0?'+':'')+p.toFixed(2)+'%';};
  const y=(v:number)=>priceBottom-(v-lo)/(hi-lo)*(priceBottom-priceTop);
  // A common scale based on the largest combined volume prevents the opposing bars from overlapping.
  const maxVol=Math.max(1,...rows.map(r=>(r.volume||0)+(auction?(r.unmatched||0):0)));
  const vy=(v:number)=>bottom-v/maxVol*(bottom-volumeTop);
  for(let i=0;i<5;i++){const v=lo+(hi-lo)*i/4,py=y(v);append('line',{x1:left,x2:width-right,y1:py,y2:py,stroke:'#dce4ef'});append('text',{'data-axis':'price',x:left-8,y:py+4,'text-anchor':'end',fill:'#6c809e','font-size':11},display(v));}
  if(reference){
   append('text',{x:width-right+8,y:priceTop-10,fill:'#6c809e','font-size':11},'涨跌幅');
   for(let i=0;i<5;i++){const v=lo+(hi-lo)*i/4;append('text',{'data-axis':'percent',x:width-right+8,y:y(v)+4,fill:v>reference?'#d64d58':v<reference?'#26957e':'#6c809e','font-size':11},percent(v));}
   append('line',{'data-reference':reference,x1:left,x2:width-right,y1:y(reference),y2:y(reference),stroke:'#9baac0','stroke-dasharray':'4 4'});
  }
  append('text',{x:left,y:priceTop-10,fill:'#6c809e','font-size':11},'价格 / 元');
  if(auction)append('line',{'data-baseline':'unmatched',x1:left,x2:width-right,y1:volumeTop,y2:volumeTop,stroke:'#dce4ef'});
  append('text',{x:left,y:volumeTop-8,fill:'#6c809e','font-size':11},auction?'匹配量 ↑（蓝） / 未匹配量 ↓（买红卖绿）· 手':'成交量 / 手');
  append('line',{x1:left,x2:width-right,y1:bottom,y2:bottom,stroke:'#dce4ef'});
  append('text',{x:left-8,y:volumeTop+10,'text-anchor':'end',fill:'#6c809e','font-size':10},display(maxVol));
  const barWidth=Math.max(1,Math.min(12,plotWidth/(kind==='daily'?slots.length:kind==='minute'?240:rows.length)*.6));
  if(kind==='daily'){
   const selected=rows.find(r=>r.time===day);if(selected){append('rect',{x:x(selected)-barWidth,y:top,width:barWidth*2,height:bottom-top,fill:'#e8efff'});append('text',{x:x(selected),y:top+12,'text-anchor':'middle',fill:'#3565d9','font-size':11},'所选日');}
   for(const r of rows)if(r.open!=null&&r.close!=null&&r.high!=null&&r.low!=null){const color=r.close>=r.open?'#e05761':'#26957e';append('line',{x1:x(r),x2:x(r),y1:y(r.high),y2:y(r.low),stroke:color});append('rect',{x:x(r)-barWidth/2,y:Math.min(y(r.open),y(r.close)),width:barWidth,height:Math.max(1,Math.abs(y(r.open)-y(r.close))),fill:color});}
  }else{
   let path='',last:Bar|undefined;
   for(const r of rows){const v=value(r);if(v==null){last=undefined;continue;}const gap=kind==='minute'&&last&&minuteOffset(r.time)-minuteOffset(last.time)>1;path+=(last&&!gap?'L':'M')+x(r)+','+y(v);last=r;}
   append('path',{d:path,fill:'none',stroke:'#507aaf','stroke-width':1.2});
   if(kind==='auction'){
    for(const r of rows)if(r.price!=null)append('circle',{cx:x(r),cy:y(r.price),r:2,fill:'#507aaf'});
    append('line',{x1:left+plotWidth/2,x2:left+plotWidth/2,y1:top,y2:bottom,stroke:'#adbcd1','stroke-dasharray':'4 4'});
   }
  }
  for(const r of rows){const color=kind==='auction'?'#87a2c5':(r.close||0)>=(r.open||0)?'#df858b':'#69ac9b';
   if(r.volume!=null)append('rect',{'data-series':'volume',x:x(r)-barWidth/2,y:vy(r.volume),width:barWidth,height:Math.max(0,bottom-vy(r.volume)),fill:color});
   if(auction&&r.unmatched!=null)append('rect',{'data-series':'unmatched',x:x(r)-barWidth/2,y:volumeTop,width:barWidth,height:Math.max(0,r.unmatched/maxVol*volumeHeight),fill:r.side?.includes('买')?'#df535b':r.side?.includes('卖')?'#26957e':'#8c94a3'});
  }
  const labels=kind==='auction'?['09:15','09:17:30','09:20','09:22:30','09:25']:kind==='minute'?['09:30','10:30','11:30 / 13:00','14:00','15:00']:Array.from({length:5},(_,i)=>slots[Math.round((slots.length-1)*i/4)]);
  labels.forEach((label,i)=>append('text',{x:left+plotWidth*i/4,y:height-8,'text-anchor':i===0?'start':i===4?'end':'middle',fill:'#6c809e','font-size':11},label));
  const cursor=append('line',{x1:left,x2:left,y1:top,y2:bottom,stroke:'#899ab3','stroke-dasharray':'3 3',visibility:'hidden'});
  svg.addEventListener('pointermove',event=>{
   const e=event as PointerEvent,rect=svg.getBoundingClientRect(),px=(e.clientX-rect.left)/rect.width*width;
   let r=rows[0];for(const candidate of rows)if(Math.abs(x(candidate)-px)<Math.abs(x(r)-px))r=candidate;
   cursor.setAttribute('x1',String(x(r)));cursor.setAttribute('x2',String(x(r)));cursor.setAttribute('visibility','visible');
   const fields=kind==='auction'?[['匹配价',display(r.price)+' 元'],['匹配量',display(r.volume)+' 手'],['匹配金额',display(r.amount)+' 元'],['未匹配量',display(r.unmatched)+' 手'],['方向',r.side||'未知']]:[['开 / 高',display(r.open)+' / '+display(r.high)],['低 / 收',display(r.low)+' / '+display(r.close)],['成交量',display(r.volume)+' 手']];
   const current=value(r);if(reference&&current!=null)fields.unshift(['涨跌幅',percent(current)]);
   tip.replaceChildren(node('strong',r.time),...fields.map(([k,v])=>node('div',k+'：'+v)));tip.hidden=false;
   tip.style.left=Math.max(0,Math.min(e.clientX-rect.left+14,host.clientWidth-tip.offsetWidth-4))+'px';
   tip.style.top=Math.max(0,Math.min(e.clientY-rect.top+12,host.clientHeight-tip.offsetHeight-4))+'px';
  });
  svg.addEventListener('pointerleave',()=>{tip.hidden=true;cursor.setAttribute('visibility','hidden');});
 }
 render();return()=>observer.disconnect();
}
