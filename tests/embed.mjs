// Minimal host using a sandboxed frame, real process pipes and a private port.
import assert from "node:assert/strict";
import {once} from "node:events";
import {createInterface} from "node:readline";
import {writeFileSync} from "node:fs";
import {join} from "node:path";

export async function testEmbed({bin,db,source,launch,command,evaluate,until}) {
    const child = launch(join(bin,"ucg-desktop.exe"),["--embed","--db",db,"--label","Demo"]);
    const reader = createInterface({input:child.stdout,crlfDelay:Infinity})[Symbol.asyncIterator]();
    async function read() {
        const line = await reader.next();
        assert(!line.done,"Unexpected end of panel stream");
        return JSON.parse(line.value);
    }
    async function rpc(id,command) {
        child.stdin.write(JSON.stringify({id,command})+"\n");
        const reply = await read();
        assert.equal(reply.type,"result");
        assert.equal(reply.id,id);
        return reply;
    }
    const ready = await read();
    assert.equal(ready.version,1);
    assert.equal(ready.type,"ready");
    assert.equal(ready.label,"Demo");
    for (const op of ["activitySettings","database","recent","index","remove","rename","asset","editor","expand","refresh","blueprint"]) {
        assert.equal((await rpc(0,{op})).data.error,"unsupportedOperation");
    }
    assert.equal((await rpc(0,{op:"search",label:"Other",name:"Run",mode:"declarations"})).data.error,"wrongLabel");
    assert.equal((await rpc(0,{op:"search",label:"Demo",name:"Run",mode:"compare",other:"Other"})).data.error,"unsupportedMode");
    assert.deepEqual((await rpc(0,{op:"init"})).data.history,[]);
    await command("Page.navigate",{url:"about:blank"});
    await command("Emulation.setDeviceMetricsOverride",{width:1440,height:960,deviceScaleFactor:1,mobile:false});
    await until(()=>evaluate('location.href==="about:blank" && document.readyState==="complete"'));
    await evaluate(`(() => {
        window.events=[];
        const frame=document.createElement("iframe");
        frame.sandbox="allow-scripts";
        frame.width="1200";
        frame.height="850";
        const channel=new MessageChannel();
        window.bridge=channel.port1;
        bridge.onmessage=event=>events.push(event.data);
        frame.onload=()=>frame.contentWindow.postMessage({type:"ucg.connect",version:1,locale:"ja"},"*",[channel.port2]);
        frame.srcdoc=${JSON.stringify(ready.html)};
        document.body.append(frame);
    })()`);
    async function receive() {
        return until(()=>evaluate("events.shift()"));
    }
    async function forward(op) {
        const request = await receive();
        assert.equal(request.type,"request");
        assert.equal(request.command.op,op);
        const response = await rpc(request.id,request.command);
        await evaluate("bridge.postMessage("+JSON.stringify(response)+")");
        return response.data;
    }
    assert.deepEqual((await forward("init")).labels.map(row=>row.label),["Demo"]);
    assert.equal((await receive()).type,"initialized");
    const open = reference=>evaluate('bridge.postMessage({type:"open",reference:'+JSON.stringify(reference)+'})');
    await open({label:"Other",name:"Run"});
    assert.equal((await receive()).type,"rejected");
    await open({version:2,name:"Run"});
    assert.equal((await receive()).type,"rejected");
    await open({name:"Run"});
    const data=await forward("search");
    assert.equal(data.count,2);
    const target = data.graph.incoming.find(id=>data.rows[id].resolution==="static");
    assert.notEqual(target,undefined);
    const call = (await rpc(0,{op:"reference",generation:data.generation,id:target})).data;
    assert.equal(call.configuration.length,64);
    assert.equal(call.target.name,"Run");
    assert(!call.target.path);
    await forward("preview");
    const first=await receive();
    assert.equal(first.type,"selected");
    assert.equal(first.reference.path,"Overloads.cpp");
    assert(!JSON.stringify(first).includes(db));
    assert(!first.reference.source);
    const frames = await command("Page.getFrameTree");
    // Chrome may place an opaque-origin frame in a separate renderer.
    let sessionId, contextId;
    if (frames.frameTree.childFrames?.length) {
        const frameId = frames.frameTree.childFrames[0].frame.id;
        contextId = (await command("Page.createIsolatedWorld",{frameId})).executionContextId;
    } else {
        const target = (await command("Target.getTargets")).targetInfos.find(
            item=>item.type==="iframe" && item.url==="about:srcdoc");
        assert(target,"missing isolated explorer");
        sessionId = (await command("Target.attachToTarget",{targetId:target.targetId,flatten:true})).sessionId;
    }
    async function inside(expression) {
        const result=await command("Runtime.evaluate",{expression,contextId,returnByValue:true},sessionId);
        assert(!result.exceptionDetails,expression);
        return result.result.value;
    }
    assert(await inside('document.documentElement.lang==="ja" && document.querySelector("#share").offsetWidth>0'));
    await inside('document.querySelectorAll("#list .entry")[1].click()');
    assert.equal((await receive()).reference,null);
    await forward("preview");
    const second=await receive();
    assert.notEqual(first.reference.column,second.reference.column);
    async function share() {
        const [left,top]=await evaluate('(()=>{const f=document.querySelector("iframe");const r=f.getBoundingClientRect();return [r.left+f.clientLeft,r.top+f.clientTop]})()');
        const [x,y]=await inside('(()=>{const b=document.querySelector("#share");b.scrollIntoView({block:"center"});const r=b.getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]})()');
        assert(await inside('!document.querySelector("#share").disabled'));
        for (const type of ["mousePressed","mouseReleased"]) {
            await command("Input.dispatchMouseEvent",{type,x:left+x,y:top+y,button:"left",clickCount:1});
        }
        return forward("reference");
    }
    await share();
    const shared=await receive();
    assert.equal(shared.type,"share");
    assert.deepEqual(shared.reference,second.reference);
    await open(shared.reference);
    assert.equal((await receive()).reference,null);
    await forward("search");
    await forward("preview");
    assert.deepEqual((await receive()).reference,second.reference);
    assert.equal((await rpc(0,{op:"reference",generation:data.generation,id:1})).data.error,"changedResults");
    writeFileSync(source,"void Changed(){}");
    assert.equal((await share()).error,"changedFile");
    assert.equal((await receive()).reference,null);
    assert(await inside('document.querySelector("#share").disabled'));
    await open(shared.reference);
    await forward("search");
    assert.equal((await receive()).reason,"missingReference");
    const exit=once(child,"exit");
    child.stdin.end();
    assert.equal((await exit)[0],0);
    console.log("Embedded explorer round trip passed");
}
