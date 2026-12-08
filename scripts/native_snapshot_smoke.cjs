// Isolated managed-Cargo project: source snapshots survive edits and deletion.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const net = require('node:net');
const {spawn} = require('node:child_process');
const {chromium} = require(process.env.QS_PLAYWRIGHT_MODULE || 'playwright');
const repo = path.resolve(__dirname, '..');
const pause = ms => new Promise(r => setTimeout(r, ms));
(async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'qs-snapshot-browser-'));
  fs.writeFileSync(root + '/config.json', JSON.stringify({root:root+'/jobs',programs:{}}));
  const socket = net.createServer();
  await new Promise(r => socket.listen(0,'127.0.0.1',r));
  const port = socket.address().port;
  await new Promise(r => socket.close(r));
  const base = 'http://127.0.0.1:'+port;
  const server = spawn(repo+'/native/research-server/target/debug/quantstone-research-server',[root+'/config.json'],{env:{...process.env,QS_NATIVE_PORT:String(port)},stdio:'ignore'});
  let browser;
  try {
    for(let i=0;i<100;i++){try{if((await fetch(base+'/health')).ok)break}catch{}await pause(100)}
    async function api(url, method='GET', body){const r=await fetch(base+url,{method,headers:{'Content-Type':'application/json'},body:body===undefined?undefined:JSON.stringify(body)});if(r.status===204)return;const v=await r.json();assert.ok(r.ok,JSON.stringify(v));return v}
    const source = `mod signal;
fn main(){
 let p=std::path::PathBuf::from(std::env::args().nth(2).unwrap());
 std::fs::create_dir_all(&p).unwrap();
 std::fs::write(p.join("progress.json"),r#"{"schema_version":1,"status":"completed","completed":1,"total":1}"#).unwrap();
 std::fs::write(p.join("result.json"),format!(r#"{{"value":{}}}"#,signal::value())).unwrap();
}`;
    // The task result format is deliberately minimal: this test is about frozen source, not synthetic performance.
    const p = await api('/api/native/projects','POST',{name:'快照浏览器测试',folder:'测试',entrypoint:'snapshot_fixture',source:'demo',files:{'Cargo.toml':'[package]\nname="snapshot_fixture"\nversion="0.1.0"\nedition="2021"\n[workspace]\n','src/main.rs':source,'src/signal.rs':'pub fn value()->usize { 42 }'}});
    const project='/api/native/projects/'+p.id;
    await api(project+'/build','POST',{});
    let built;
    for(let i=0;i<300;i++){built=await api(project);if(built.build.status!=='running')break;await pause(100)}
    assert.equal(built.build.status,'completed',built.build.log);
    const job=await api(project+'/runs','POST',{initial_cash:'10000000',end:'2024-12-31'});
    for(let i=0;i<100;i++){const j=await api('/api/native/runs/'+job.id);if(!['running','starting'].includes(j.status))break;await pause(100)}
    assert.equal((await api('/api/native/runs/'+job.id)).status,'completed');
    assert.equal((await api('/api/native/runs/'+job.id+'/result')).value,42);
    const changed={...p.draft,files:{...p.draft.files,'src/signal.rs':'changed current code'}};
    await api(project,'PUT',changed);await api(project,'DELETE');
    browser=await chromium.launch({headless:true,...(process.env.QS_CHROMIUM?{executablePath:process.env.QS_CHROMIUM}:{})});
    const page=await browser.newPage({viewport:{width:1440,height:1000}}),errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    await page.goto(base+'/runs/'+job.id);
    await page.locator('#snapshot').click();
    await page.locator('.snapshot-code .cm-editor').waitFor();
    assert.equal(await page.locator('.snapshot-code .cm-content').getAttribute('contenteditable'),'false');
    await page.locator('.snapshot-grid nav button').filter({hasText:'src/signal.rs'}).click();
    await page.waitForFunction(()=>document.querySelector('.snapshot-code').textContent.includes('42'));
    await page.locator('.snapshot-dialog summary').click();
    assert.ok((await page.locator('.snapshot-dialog details').textContent()).includes('10000000'));
    const archive=await fetch(base+'/api/native/runs/'+job.id+'/artifact/download');assert.equal(archive.status,200);
    const zip=Buffer.from(await archive.arrayBuffer());assert.equal(zip.readUInt32LE(0),0x04034b50);
    await page.screenshot({path:root+'/snapshot.png'});
    await page.getByRole('button',{name:'复制为新策略',exact:true}).click();
    const form=page.getByRole('dialog',{name:'复制为新策略',exact:true});
    await form.getByLabel('策略名称').fill('独立恢复版本');
    await form.getByRole('button',{name:'创建',exact:true}).click();
    await page.waitForURL(/\/strategies\//);
    const restored=await api('/api/native/projects/'+new URL(page.url()).pathname.split('/')[2]);
    assert.notEqual(restored.id,p.id);assert.equal(restored.draft.files['src/signal.rs'],'pub fn value()->usize { 42 }');
    assert.equal(restored.build,null);assert.deepEqual(errors,[]);
    console.log(JSON.stringify({passed:true,root,checks:['read-only Rust source','file selection','saved parameters','ZIP download','original deleted','restore original snapshot']}));
  } finally {
    if(browser)await browser.close();
    const stopped=new Promise(r=>server.once('exit',r));server.kill('SIGTERM');await stopped;
  }
})().catch(e=>{console.error(e);process.exitCode=1});
