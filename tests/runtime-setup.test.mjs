import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {runInNewContext} from 'node:vm';

const lifecycle = await readFile(new URL('../web/runtime/lifecycle.js',import.meta.url),'utf8');
const reset = await readFile(new URL('../web/runtime/reset.js',import.meta.url),'utf8');
const runtime = await readFile(new URL('../web/runtime/runtime.js',import.meta.url),'utf8');
const flush = async () => { for (let i=0;i<50;i++) await Promise.resolve(); };

async function cleanup(t, {enumerate=true, abort=false, hang=false, denied=false, stop=false, absent=false}={}) {
  t.mock.timers.enable({apis:['setTimeout']});
  const opened=[],cleared=[],sent=[],redirects=[];
  const context={setTimeout,clearTimeout,Set,Promise,
    createRuntimeBridge:async()=>({query:'channel=fixture',send:(type,data)=>sent.push({type,...data})}),
    localStorage:{clear(){if(denied)throw new Error('sensitive browser exception');}},sessionStorage:{clear(){}},
    navigator:{serviceWorker:{getRegistrations:async()=>[{unregister:async()=>{}}]}},
    caches:{keys:async()=>['old-cache'],delete:async()=>{}},
    indexedDB:{...(enumerate?{databases:async()=>[{name:'destination-db'}]}:{}),open(name){
      opened.push(name);
      const request={result:{objectStoreNames:['cookies','config'],close(){},transaction(){
        const tx={objectStore(store){return {clear(){cleared.push({name,store});}};}};
        queueMicrotask(()=>abort?tx.onabort():tx.oncomplete());return tx;
      }}};
      if(!hang)queueMicrotask(()=>{
        if(absent) {
          request.transaction={abort:()=>queueMicrotask(()=>request.onerror())};
          request.onupgradeneeded({oldVersion:0});
        } else request.onsuccess();
      });
      return request;
    }},location:{hash:stop?'#stop':'',replace:url=>redirects.push(url)},document:{body:{textContent:''}}};
  const task=runInNewContext(lifecycle+'\n'+reset,context);
  await flush();
  return {task,context,opened,cleared,sent,redirects};
}

test('cleanup clears the pinned engine database without IndexedDB enumeration',async t=>{
  const e=await cleanup(t,{enumerate:false});await e.task;
  assert.deepEqual(e.opened,['$scramjet']);assert.equal(e.cleared.length,2);
  assert.deepEqual(e.redirects,['/index.html?channel=fixture']);
});

test('cleanup includes engine data even when enumeration omits it and clears other destination stores',async t=>{
  const e=await cleanup(t);await e.task;
  assert.deepEqual(e.opened,['$scramjet','destination-db']);assert.equal(e.cleared.length,4);
});

test('cold-profile cleanup never creates an empty engine schema',async t=>{
  const e=await cleanup(t,{enumerate:false,absent:true});await e.task;
  assert.deepEqual(e.opened,['$scramjet']);assert.equal(e.cleared.length,0);
  assert.deepEqual(e.redirects,['/index.html?channel=fixture']);
});

for(const options of [{abort:true},{hang:true},{denied:true}]) {
  test(`failed cleanup never opens a browsing runtime: ${JSON.stringify(options)}`,async t=>{
    const e=await cleanup(t,options);
    t.mock.timers.tick(6000);await e.task;
    assert.equal(e.redirects.length,0);assert.equal(e.sent.at(-1).type,'error');
    assert.match(e.context.document.body.textContent,/Reload/);
    assert.doesNotMatch(e.context.document.body.textContent,/sensitive/);
  });
}

test('Stop acknowledges clearing only after every store commits',async t=>{
  const e=await cleanup(t,{stop:true});await e.task;
  assert.equal(e.cleared.length,4);assert.equal(e.sent.at(-1).type,'cleared');
  assert.equal(e.redirects.length,0);
});

test('service worker activation times out and removes its listener; ready does not imply control',async t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  const listeners=new Set();
  const serviceWorker={ready:Promise.resolve(),controller:{scriptURL:'https://old.test/sw.js?channel=fixture'},
    addEventListener:(type,listener)=>listeners.add(listener),removeEventListener:(type,listener)=>listeners.delete(listener)};
  const context={setTimeout,clearTimeout,URL,Promise,navigator:{serviceWorker},location:{href:'https://runtime.test/index.html'}};
  runInNewContext(lifecycle,context);
  const task=context.waitForRuntimeWorker('/sw.js?channel=fixture');
  const rejection=assert.rejects(task,/did not activate/);
  await flush();assert.equal(listeners.size,1);
  t.mock.timers.tick(12000);await rejection;assert.equal(listeners.size,0);
  const success=context.waitForRuntimeWorker('/sw.js?channel=fixture');await flush();
  serviceWorker.controller.scriptURL='https://runtime.test/sw.js?channel=fixture';
  for(const changed of listeners)changed();await success;assert.equal(listeners.size,0);
});

for(const step of ['features','storage','register','transport']) {
  test(`runtime ${step} failure replaces Preparing with a bounded actionable error`,async t=>{
    t.mock.timers.enable({apis:['setTimeout']});
    const sent=[],loading={textContent:'Preparing your browsing session…'},window=new EventTarget();
    const hang=()=>new Promise(()=>{});
    const context={setTimeout,clearTimeout,URL,Promise,WebAssembly,SharedWorker:class{},window,
      location:{href:'https://runtime.test/index.html'},document:{getElementById:()=>loading},
      createRuntimeBridge:async()=>({query:'fixture',send:(type,data)=>sent.push({type,...data}),accepts:()=>true}),
      prepareRuntimeData:async()=>{},preloadEngine:async()=>{},
      navigator:{...(step==='features'?{}:{serviceWorker:{controller:{scriptURL:'https://runtime.test/sw.js?fixture'},register:step==='register'?hang:async()=>{}}})},
      $scramjetLoadController:()=>({ScramjetController:class {init(){return step==='storage'?hang():Promise.resolve();}}}),
      BareMux:{BareMuxConnection:class {setTransport(){return hang();}}}};
    const task=runInNewContext(lifecycle+'\n'+runtime,context);
    await flush();
    if(step==='transport') {
      assert.equal(sent.at(-1).type,'ready');
      const event=new Event('message');event.data={command:'start',engineId:'test',ticket:'test',url:'https://example.com'};
      window.dispatchEvent(event);await flush();
    }
    t.mock.timers.tick(step==='transport'?75000:12000);await flush();await task;
    assert.equal(sent.at(-1).type,'error');assert.match(loading.textContent,/Reload|full browser/);
    assert.doesNotMatch(loading.textContent,/Preparing/);
  });
}

async function startable(t, {data, transport=async()=>{}, preload=async()=>{}}) {
  t.mock.timers.enable({apis:['setTimeout','Date']});
  const sent=[],opened=[],window=new EventTarget();
  const node=()=>({setAttribute(){},addEventListener(){},remove(){},style:{}});
  const context={Date,setTimeout,clearTimeout,URL,Promise,WebAssembly,SharedWorker:class{},window,
    location:{href:'https://runtime.test/index.html'},document:{getElementById:()=>null,body:{appendChild(){}}},
    createRuntimeBridge:async()=>({query:'fixture',send:(type,value)=>sent.push({type,...value}),accepts:()=>true}),
    prepareRuntimeData:data,preloadEngine:preload,
    navigator:{serviceWorker:{controller:{scriptURL:'https://runtime.test/sw.js?fixture'},register:async()=>{}}},
    $scramjetLoadController:()=>({ScramjetController:class {
      async init(){}
      createFrame(){return {frame:node(),addEventListener(){},go:url=>opened.push(url)};}
    }}),
    BareMux:{BareMuxConnection:class {setTransport(){return transport();}}}};
  await runInNewContext(lifecycle+'\n'+runtime,context);
  const command=async (name,recovery)=>{
    const event=new Event('message');event.data={recovery,command:name,engineId:name,ticket:'test',url:'https://example.com'};
    window.dispatchEvent(event);await flush();
  };
  return {sent,opened,command};
}

test('a slow suffix download does not delay ready, but no website opens before it finishes',async t=>{
  let finish;
  const e=await startable(t,{data:()=>new Promise(resolve=>{finish=resolve;})});
  assert.equal(e.sent.at(-1).type,'ready');
  await e.command('start');
  t.mock.timers.tick(40000);await flush();
  assert.deepEqual(e.opened,[]);assert.equal(e.sent.at(-1).type,'ready');
  finish();await flush();
  assert.deepEqual(e.opened,['https://example.com']);
});

test('a transport download slower than twelve seconds still starts',async t=>{
  let finish;
  const e=await startable(t,{data:async()=>{},transport:()=>new Promise(resolve=>{finish=resolve;})});
  await e.command('start');t.mock.timers.tick(40000);await flush();
  finish();await flush();
  assert.deepEqual(e.opened,['https://example.com']);
});

for(const failure of ['rejected','stalled']) {
  test(`a ${failure} suffix download is reported and Reload downloads it again`,async t=>{
    let calls=0;
    const e=await startable(t,{data:()=>++calls>1?Promise.resolve()
      :failure==='rejected'?Promise.reject(new Error('sensitive detail')):new Promise(()=>{})});
    await e.command('start');t.mock.timers.tick(75000);await flush();
    assert.deepEqual(e.opened,[]);assert.equal(e.sent.at(-1).type,'error');
    assert.match(e.sent.at(-1).message,/Reload/);assert.doesNotMatch(e.sent.at(-1).message,/sensitive/);
    await e.command('reconnect');
    assert.equal(calls,2);assert.deepEqual(e.opened,['https://example.com']);
  });
}

test('a download that outlives the ticket asks the SDK for a new one before connecting',async t=>{
  let finish;
  const e=await startable(t,{data:async()=>{},transport:()=>finish?Promise.resolve():new Promise(resolve=>{finish=resolve;})});
  await e.command('start',true);t.mock.timers.tick(40000);finish();await flush();
  assert.deepEqual(e.opened,[]);
  const {type,reason,method,url,engineId}=e.sent.at(-1);
  assert.deepEqual({type,reason,method,url,engineId},{type:'proxy-failure',reason:'websocket',method:'GET',url:'https://example.com',engineId:'start'});
  await e.command('reconnect',true);
  assert.deepEqual(e.opened,['https://example.com']);
});

test('a quick download uses the ticket it was given',async t=>{
  let finish;
  const e=await startable(t,{data:async()=>{},transport:()=>new Promise(resolve=>{finish=resolve;})});
  await e.command('start',true);t.mock.timers.tick(15000);finish();await flush();
  assert.deepEqual(e.opened,['https://example.com']);
  assert.ok(!e.sent.some(message=>message.type==='proxy-failure'));
});

test('the WASM file downloads with the other engine files, before a website opens',async t=>{
  let finish,calls=0;
  const e=await startable(t,{data:async()=>{},preload:()=>{calls++;return new Promise(resolve=>{finish=resolve;});}});
  assert.equal(calls,1);assert.equal(e.sent.at(-1).type,'ready');
  await e.command('start',true);
  assert.deepEqual(e.opened,[]);
  finish();await flush();
  assert.equal(calls,1);assert.deepEqual(e.opened,['https://example.com']);
});
