// Public synthetic lifecycle/browser test. No private strategies or production data.
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),os=require('node:os'),net=require('node:net'),{spawn}=require('node:child_process');
const {chromium}=require(process.env.QS_PLAYWRIGHT_MODULE||'playwright');
const pause=ms=>new Promise(r=>setTimeout(r,ms));
(async()=>{
 const root=fs.mkdtempSync(path.join(os.tmpdir(),'qs-native-sim-')),repo=path.resolve(__dirname,'..');
 const rows=Array.from({length:8},(_,i)=>['TEST',{day:`2024-01-${String(i+2).padStart(2,'0')}`,open:'10',close:'10.2',volume:'10000',upper:'11',lower:'9',ratio:'1',vwap:'10.1'}]);
 fs.writeFileSync(root+'/fixture.json',JSON.stringify({rows,symbols:['TEST']}));
 fs.writeFileSync(root+'/config.json',JSON.stringify({root:root+'/jobs',programs:{fixture:{executable:repo+'/native/backtest-engine/target/debug/examples/daily_replay',args:[root+'/fixture.json'],revision:'test',resumable:true,readiness:true,report:{name:'模拟盘验证',frequency:'1d',source:'demo'}}}}));
 const socket=net.createServer();await new Promise(r=>socket.listen(0,'127.0.0.1',r));const port=socket.address().port;await new Promise(r=>socket.close(r));const base='http://127.0.0.1:'+port;
 const server=spawn(repo+'/native/research-server/target/debug/quantstone-research-server',[root+'/config.json'],{env:{...process.env,QS_NATIVE_PORT:String(port)},stdio:'ignore'});let browser;
 try{
 for(let i=0;i<100;i++){try{if((await fetch(base+'/health')).ok)break}catch{}await pause(100)}
 async function api(url,method='GET',body){const response=await fetch(base+url,{method,headers:{'Content-Type':'application/json'},body:body===undefined?undefined:JSON.stringify(body)});const result=await response.json();assert.ok(response.ok,JSON.stringify(result));return result}
 async function done(id){for(let i=0;i<100;i++){const job=await api('/api/native/runs/'+id);if(job.status==='completed')return job;if(job.status==='failed')throw Error(JSON.stringify(job));await pause(100)}throw Error('timeout')}
 const source=await api('/api/native/runs','POST',{program:'fixture',parameters:{end:'2024-01-04'}});await done(source.id);
 const original=fs.readFileSync(root+'/jobs/'+source.id+'/task/days/2024-01-02.json','utf8');
 const sim=await api('/api/native/simulations','POST',{source_run:source.id,name:'隔离模拟盘',end:'2024-01-06'});await done(sim.id);
 await api('/api/native/simulations/'+sim.id+'/update','POST',{end:'2024-01-09'});await done(sim.id);
 assert.equal(fs.readFileSync(root+'/jobs/'+sim.id+'/task/days/2024-01-02.json','utf8'),original);
 assert.equal(fs.readdirSync(root+'/jobs/'+sim.id+'/task/days').length,8);
 browser=await chromium.launch({headless:true,...(process.env.QS_CHROMIUM?{executablePath:process.env.QS_CHROMIUM}:{})});const page=await browser.newPage({viewport:{width:1500,height:1000}}),errors=[];page.on('pageerror',e=>errors.push(e.message));
 await page.goto(base+'/simulations');await page.locator('.simulation-sparkline canvas').waitFor();assert.equal(await page.locator('body>header nav a').count(),3);assert.equal(await page.locator('body>header nav a.active').textContent(),'模拟交易');await page.getByRole('columnheader',{name:'来源策略',exact:true}).waitFor();await page.screenshot({path:root+'/list.png',fullPage:true});await page.getByRole('link',{name:'隔离模拟盘',exact:true}).click();await page.locator('#simulation-controls').waitFor();assert.equal(await page.locator('#back').textContent(),'‹ 模拟盘列表');const sidebar=await page.locator('.report-tabs').boundingBox(),content=await page.locator('.report-content').boundingBox();assert.ok(sidebar.x+sidebar.width<=content.x+1);assert.ok(sidebar.height>sidebar.width);assert.equal(await page.locator('body>header nav a.active').textContent(),'模拟交易');
 await page.selectOption('#simulation-mode','automatic');await page.locator('#simulation-time').fill('19:10');await page.getByRole('button',{name:'保存设置',exact:true}).click();await page.waitForFunction(()=>document.querySelector('#simulation-message').textContent==='已保存');assert.equal((await api('/api/native/simulations/'+sim.id)).run_time,'19:10');
 await page.getByRole('button',{name:'更新至最新',exact:true}).click();await page.waitForFunction(()=>document.querySelector('#simulation-message').textContent==='等待数据更新');
 await page.screenshot({path:root+'/simulation.png',fullPage:true});await page.locator('#back').click();await page.getByRole('button',{name:'删除 隔离模拟盘',exact:true}).click();await page.locator('dialog').getByRole('button',{name:'删除',exact:true}).click();await page.waitForFunction(()=>document.querySelector('#count').textContent==='0 个模拟盘');await page.getByText('暂无模拟盘',{exact:true}).waitFor();await page.screenshot({path:root+'/empty.png',fullPage:true});assert.equal((await api('/api/native/runs/'+source.id)).status,'completed');assert.equal(errors.length,0,errors.join('\n'));
 console.log(JSON.stringify({passed:true,root,checks:['fork history preserved','incremental update','simulation report','settings','waiting data','delete without source loss']}));
 }finally{if(browser)await browser.close();server.kill('SIGTERM');await new Promise(r=>server.once('exit',r))}
})().catch(e=>{console.error(e);process.exitCode=1});
