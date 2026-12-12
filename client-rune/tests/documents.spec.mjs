// Production-generated local pages, not a reimplementation of their renderer.
import {test,after,before} from 'node:test';
import assert from 'node:assert/strict';
import {readFile,writeFile} from 'node:fs/promises';
import {chromium} from 'playwright-core';
import path from 'node:path';
import {createServer} from 'node:http';
const directory=process.env.RUNE_DOCUMENT_FIXTURES;
assert(directory&&path.isAbsolute(directory),'Set RUNE_DOCUMENT_FIXTURES to pages emitted by the Rust document test.');
const mailSource=await readFile(new URL('../src/content_host/native.rs',import.meta.url),'utf8');
const mailFit=mailSource.match(/const MAIL_FIT:\s*&str\s*=\s*r#"([\s\S]*?)"#;/)?.[1];
assert(mailFit,'Expected the production MAIL_FIT Rust raw string.');
let browser;
let server,origin;
const attempts=[];
const mailLayouts=[];
before(async()=>{
  server=createServer(async(request,response)=>{
    const name=request.url?.slice(1);
    if(name==='wide-mail'){
      response.writeHead(200,{
        'Content-Type':'text/html; charset=utf-8',
        'Content-Security-Policy':"sandbox allow-same-origin; script-src 'none'; object-src 'none'; frame-src 'none'",
        'Cache-Control':'no-store','Referrer-Policy':'no-referrer',
      }).end(`<!doctype html><meta charset="utf-8"><style>
        body{margin:0}#wide{position:relative;width:1800px;height:1200px;color:white;background:linear-gradient(90deg,#123,#789)}
        #end{position:absolute;right:8px}
      </style><div id="wide">宽邮件正文<span id="end">正文右端</span></div>
      <script>window.mailPwned=true;window.ipc?.postMessage('mail-probe');fetch('https://example.invalid/mail-leak')</script>
      <script src="https://example.invalid/mail-script.js"></script>`);
      return;
    }
    if(!/^[a-z.-]+$/.test(name||'')){response.writeHead(404).end();return;}
    try{
      const headers=Object.fromEntries(JSON.parse(await readFile(path.join(directory,name+'.headers.json'),'utf8')));
      const html=await readFile(path.join(directory,name+'.html'));
      response.writeHead(200,headers).end(html);
    }catch{response.writeHead(404).end();}
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  origin=`http://127.0.0.1:${server.address().port}`;
  browser=await chromium.launch({headless:true,executablePath:process.env.CHROMIUM_PATH});
});
after(async()=>{
  await browser?.close();
  if(server)await new Promise(resolve=>server.close(resolve));
  await writeFile(path.join(directory,'browser-results.json'),JSON.stringify({networkAttempts:attempts,mailLayouts,realAccounts:false},null,2)+'\n');
});
async function open(name,heard){
  const page=await browser.newPage({viewport:{width:800,height:600}});
  if(heard)page.on('console',heard);
  page.on('dialog',()=>assert.fail('Document attempted to open a JavaScript dialog.'));
  await page.route('**/*',route=>{
    const url=route.request().url();
    if(url===`${origin}/${name}`&&route.request().resourceType()==='document')return route.continue();
    if(!url.startsWith('data:')&&!url.startsWith('blob:'))attempts.push(url);
    return route.abort();
  });
  await page.goto(`${origin}/${name}`);
  await page.locator('#document[data-state="ready"],#document[data-state="failed"]').waitFor({timeout:20000});
  return page;
}
test('actual Word, Excel and slides match the source document readers',async()=>{
  for(const name of ['word.docx','sheet.xlsx','slides.pptx']){
    const page=await open(name);
    assert.equal(await page.locator('#document').getAttribute('data-state'),'ready',name);
    assert((await page.locator('#document').innerText()).trim().length>0,name);
    assert.equal(await page.evaluate(()=>window.documentPwned),undefined);
    await page.close();
  }
});
test('CSV keeps quoted newlines and truncates a large table at 2000 rows',async()=>{
  const page=await open('table.csv');
  assert.equal(await page.locator('tr').count(),3);
  assert.equal(await page.locator('tr').nth(2).locator('td').first().textContent(),'多行\n内容');
  await page.close();
  const long=await open('long.csv');
  assert.equal(await long.locator('tr').count(),2000);
  assert.match(await long.locator('.ui-note').innerText(),/2000/);
  await long.close();
});
test('HTML attachments and markdown cannot execute scripts or load external resources',async()=>{
  for(const name of ['unsafe.html','links.md']){
    const page=await open(name);
    assert.equal(await page.evaluate(()=>window.documentPwned),undefined);
    assert.equal(await page.locator('#document iframe,#document script').count(),0);
    assert.equal(await page.locator('#document img').count(),0);
    assert.equal(await page.locator('#document a[href^="javascript:"]').count(),0);
    assert.equal(await page.evaluate(()=>typeof window.ipc),'undefined');
    if(name==='unsafe.html')assert.match(await page.locator('code').innerText(),/<script>/);
    await page.close();
  }
  assert.deepEqual(attempts,[]);
});
test('PDF rasterization uses the bundled worker without eval or remote assets',async()=>{
  const page=await open('page.pdf');
  assert.equal(await page.locator('#document').getAttribute('data-state'),'ready');
  await page.locator('canvas[data-painted="true"]').waitFor({timeout:20000});
  const colors=await page.locator('canvas').evaluate(canvas=>Array.from(canvas.getContext('2d').getImageData(40,canvas.height-80,1,1).data));
  assert(colors[2]>colors[0],`Expected blue PDF rectangle, got ${colors}`);
  await page.close();
});
test('scanned PDF pages show their pictures without WebAssembly',async()=>{
  // JPEG 2000, fax and JBIG2 squares side by side. pdf.js decodes them with WebAssembly, which
  // this page forbids, or with the JavaScript decoders bundled beside it.
  const page=await open('scanned.pdf');
  await page.locator('canvas[data-painted="true"]').waitFor({timeout:20000});
  const squares=await page.locator('canvas').evaluate(canvas=>[1,3,5].map(sixth=>Array.from(canvas.getContext('2d').getImageData(Math.round(canvas.width*sixth/6),Math.round(canvas.height/2),1,1).data)));
  for(const [index,[red,green,blue,alpha]] of squares.entries())assert(alpha>128&&red+green+blue<200,`picture ${index+1} is missing: ${squares[index]}`);
  await page.close();
});
test('PDF text draws whether the file carries its font or only names it',async()=>{
  // An embedded font goes through the worker's own font writer: a worker whose text was
  // mangled on the way in writes tables the browser refuses, and the text becomes boxes.
  const said=[];
  const font=await open('font.pdf',message=>said.push(message.text()));
  await font.locator('canvas[data-painted="true"]').waitFor({timeout:20000});
  assert.deepEqual(said.filter(line=>/Failed to load font|OTS parsing error/.test(line)),[]);
  await font.close();
  // Japanese in a font the file only names needs the bundled character maps.
  for(const name of ['unicode.pdf','sjis.pdf','identity.pdf']){
    const page=await open(name);
    await page.locator('canvas[data-painted="true"]').waitFor({timeout:20000});
    const ink=await page.locator('canvas').evaluate(canvas=>{
      const {data}=canvas.getContext('2d').getImageData(0,0,canvas.width,canvas.height);
      let dark=0;
      for(let at=0;at<data.length;at+=4)if(data[at+3]>128&&data[at]+data[at+1]+data[at+2]<200)dark++;
      return dark;
    });
    assert(ink>200,`${name}: expected drawn text, got ${ink} dark pixels`);
    await page.close();
  }
  assert.deepEqual(attempts,[]);
});
test('text files in Shift_JIS, Big5 and UTF-16 read as written',async()=>{
  const japanese=await open('sjis.csv');
  assert.equal(await japanese.locator('td').first().textContent(),'ご請求書');
  assert.equal(await japanese.locator('tr').nth(1).locator('td').first().textContent(),'テスト');
  await japanese.close();
  const taiwan=await open('taiwan.csv');
  assert.equal(await taiwan.locator('td').first().textContent(),'發票金額合計');
  await taiwan.close();
  const unicode=await open('bom.txt');
  assert.equal(await unicode.locator('code').innerText(),'名前\t値');
  await unicode.close();
});
test('malformed document shows an error without executing fallback content',async()=>{
  const page=await open('invalid.docx');
  assert.equal(await page.locator('#document').getAttribute('data-state'),'failed');
  assert((await page.locator('.ui-error').innerText()).length>0);
  await page.close();
});

// Native document-start injection cannot rely on deferred callbacks in a sandbox
// without allow-scripts. Exercise the exact synchronous production script through
// privileged host evaluation after load/bounds changes and the existing 500ms poll.
test('production mail fitting preserves readable scale and scrolling across resize and late content without page capabilities',async()=>{
  const context=await browser.newContext({viewport:{width:360,height:400}});
  const mailAttempts=[];
  const errors=[];
  const consoleErrors=[];
  try{
    await context.route('**/*',route=>{
      const request=route.request();
      if(request.url()===`${origin}/wide-mail`&&request.resourceType()==='document')return route.continue();
      mailAttempts.push(request.url());
      return route.abort();
    });
    const page=await context.newPage();
    page.on('dialog',()=>assert.fail('Mail attempted to open a JavaScript dialog.'));
    page.on('pageerror',error=>errors.push(error.message));
    page.on('console',message=>{if(message.type()==='error')consoleErrors.push(message.text());});
    const response=await page.goto(`${origin}/wide-mail`);
    assert.match(response.headers()['content-security-policy'],/script-src 'none'/);
    async function fitted(width,scale,contentWidth){
      await page.evaluate(mailFit);
      const metrics=await page.evaluate(()=>{
        const root=document.documentElement;
        const wide=document.querySelector('#wide').getBoundingClientRect();
        return {viewport:innerWidth,zoom:root.style.zoom,scrollWidth:root.scrollWidth,clientWidth:root.clientWidth,wideWidth:wide.width};
      });
      mailLayouts.push(metrics);
      const detail=JSON.stringify({expected:{width,scale,contentWidth},metrics,errors,consoleErrors});
      assert.equal(metrics.viewport,width,detail);
      assert.equal(metrics.zoom,scale===1?'':String(scale),detail);
      assert(Math.abs(metrics.wideWidth-contentWidth)<2,detail);
      if(contentWidth>width){
        assert(metrics.scrollWidth>metrics.clientWidth,detail);
      }else{
        assert(metrics.scrollWidth<=metrics.clientWidth+2,detail);
      }
    }
    // It intentionally caps shrinking at 3/4 so a wide letter stays legible.
    // Check actual geometry, including the middle range and clearing stale zoom.
    await fitted(360,0.75,1350);
    await page.screenshot({path:path.join(directory,'mail-narrow.png')});
    await page.evaluate(()=>scrollTo(document.documentElement.scrollWidth,200));
    const position=await page.evaluate(()=>({x:scrollX,y:scrollY}));
    assert(position.x>0&&position.y>0,'Wide mail must be scrollable in both directions.');
    for(let poll=0;poll<3;poll++){
      await fitted(360,0.75,1350); // Repeated visible-slot polls must not snap back left.
      assert.deepEqual(await page.evaluate(()=>({x:scrollX,y:scrollY})),position);
    }
    const right=await page.locator('#wide').evaluate(element=>element.getBoundingClientRect().right);
    assert(Math.abs(right-360)<2,'The right end must remain reachable after polling.');
    await page.screenshot({path:path.join(directory,'mail-narrow-scrolled.png')});
    await page.evaluate(()=>scrollTo(0,0));
    for(const [width,scale,contentWidth] of [[1440,0.8,1440],[2000,1,1800],[1440,0.8,1440],[360,0.75,1350]]){
      await page.setViewportSize({width,height:400});
      await fitted(width,scale,contentWidth); // ContentHost::place follows new bounds.
    }
    await page.setViewportSize({width:1440,height:400});
    await fitted(1440,0.8,1440);
    // Browser automation introduces late layout data, never an executable script
    // from the mail. Cross the scale floor to prove that the poll measures again.
    await page.locator('#wide').evaluate(element=>{element.style.width='2400px';});
    await new Promise(resolve=>setTimeout(resolve,500));
    await fitted(1440,0.75,1800);
    await page.locator('#wide').evaluate(element=>{element.style.width='1800px';});
    await new Promise(resolve=>setTimeout(resolve,500));
    await fitted(1440,0.8,1440);
    await page.screenshot({path:path.join(directory,'mail-wide-fit.png')});
    assert.equal(await page.evaluate(()=>window.mailPwned),undefined);
    assert.equal(await page.evaluate(()=>typeof window.ipc),'undefined');
    assert.equal(await page.evaluate(()=>typeof window.chrome?.webview),'undefined');
    assert.deepEqual(errors,[]);
    assert.deepEqual(mailAttempts,[]);
  }finally{
    await context.close();
  }
});
