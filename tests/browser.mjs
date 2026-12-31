// Exercise the actual loopback server in a disposable Chrome profile. Node 22+.
import assert from "node:assert/strict";
import {testEmbed} from "./embed.mjs";
import {spawn, execFileSync} from "node:child_process";
import {mkdtempSync, writeFileSync, readFileSync, renameSync} from "node:fs";
import {rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {once} from "node:events";
import {setTimeout as delay} from "node:timers/promises";

const bin = resolve(process.argv[2]);
const folder = mkdtempSync(join(tmpdir(), "ucg-ui-"));
const db = join(folder, "workspace.db");
const source = join(folder, "Overloads.cpp");
const children = [];
function launch(command, args, options = {}) {
    const child = spawn(command, args, {windowsHide:true, ...options});
    children.push(child);
    return child;
}
async function until(test) {
    for (let attempt = 0; attempt < 150; ++attempt) {
        const result = await test();
        if (result) return result;
        await delay(100);
    }
    throw Error("Timed out waiting for " + test);
}

let socket;
try {
    writeFileSync(source, "#define INC(x) x + 1\nvoid First(){} void Second(){}\n"+
        "void Run(int){First();} void Run(float){Second();}\nint value=INC(1);\n"+
        "void IntegerCaller(){Run(1);} void FloatCaller(){Run(1.f);}\n");
    const alternateRoot = mkdtempSync(join(folder,"other-"));
    const alternate = join(alternateRoot,"Alternate.cpp");
    writeFileSync(alternate, "void First(){} void Other(){}\nvoid Run(int){First();Other();}\n"+
        "void IntegerCaller(){Run(1);} void Added(){Run(2);}\n");
    execFileSync(join(bin,"ucg.exe"), ["--db",db,"index","Other",alternateRoot]);
    execFileSync(join(bin,"ucg.exe"), ["--db",db,"index","Demo",source]);
    execFileSync(join(bin,"ucg.exe"), ["--db",db,"analyze","Demo",source]);
    const gui = launch(join(bin,"ucg-desktop.exe"), ["--db",db,"--no-browser"],
        {env:{...process.env,USERPROFILE:folder}});
    const address = String((await once(gui.stdout,"data"))[0]).trim();
    const profile = join(folder, "browser");
    launch(join(process.env.ProgramFiles,"Google/Chrome/Application/chrome.exe"),
        ["--headless","--no-first-run","--disable-background-networking","--remote-debugging-port=0",
         "--user-data-dir="+profile,"about:blank"], {stdio:"ignore"});
    const port = await until(() => {
        try {return readFileSync(join(profile,"DevToolsActivePort"),"utf8").split("\n")[0];}
        catch {return false;}
    });
    const tabs = await (await fetch("http://127.0.0.1:"+port+"/json")).json();
    socket = new WebSocket(tabs.find(tab => tab.type==="page").webSocketDebuggerUrl);
    await once(socket,"open");
    let serial = 0;
    async function command(method, params, sessionId) {
        const id = ++serial;
        socket.send(JSON.stringify({id,method,params,sessionId}));
        for (;;) {
            const [event] = await once(socket,"message",{signal:AbortSignal.timeout(30000)});
            const reply = JSON.parse(event.data);
            if (reply.id !== id) continue;
            assert(!reply.error, method);
            return reply.result;
        }
    }
    async function evaluate(expression) {
        const reply = await command("Runtime.evaluate",{expression,returnByValue:true,awaitPromise:true});
        assert(!reply.exceptionDetails, expression + " " + reply.result.description);
        return reply.result.value;
    }
    await command("Page.navigate",{url:address});
    await until(() => evaluate('typeof initialized !== "undefined" && initialized'));
    assert.equal(await evaluate('byId("startup").value'), "ask");
    for (const mode of ["window","browser","ask"]) {
        await evaluate(`byId("startup").value="${mode}";byId("startup").onchange()`);
        await until(() => evaluate('!byId("startup").disabled'));
        assert.equal(readFileSync(join(folder,".unrealcodegraph","ui-startup"),"utf8"),mode);
    }
    console.log("Initial device pixel ratio",await evaluate("window.devicePixelRatio"));
    const initialTree = await command("Accessibility.getFullAXTree");
    assert(initialTree.nodes.some(node=>node.role.value==="button" && node.name?.value));
    await evaluate('label.value="Demo";query.value="Run";search()');
    assert.equal(await evaluate("found.count"),2);
    for (const id of [0,1]) {
        await evaluate("selectMatch("+id+")");
        const [title,callee,count] = await evaluate('[byId("focus").querySelector(".symbol").title,byId("outgoing").querySelector(".symbol").title,byId("outgoing").childElementCount]');
        assert.match(title,/Run\((int|float)\)/);
        assert.equal(count,1);
        assert(callee.includes(title.includes("(int)") ? "First" : "Second"));
        const callers = await evaluate('Array.from(byId("incoming").querySelectorAll(".symbol"),node=>node.textContent)');
        assert.equal(callers.length,1);
        assert(callers[0].includes(title.includes("(int)") ? "IntegerCaller" : "FloatCaller"));
    }
    await evaluate('byId("macroView").click()');
    await until(() => evaluate('sides.innerText.includes("1 + 1")'));
    assert(await evaluate('sides.querySelectorAll("pre")[0].childElementCount===sides.querySelectorAll("pre")[1].childElementCount'));
    await evaluate('modal.close();query.value="Changed";query.dispatchEvent(new Event("input"))');
    assert(await evaluate('byId("results").hidden && !found'));
    await evaluate('byId("clearQuery").click();language.value="ja";language.onchange()');
    assert(await evaluate('!query.value && entries.length===1 && document.documentElement.lang==="ja"'));
    await evaluate('jump("Run")');
    await evaluate('byId("zoomIn").click()');
    assert(await evaluate('scale>1'));
    await evaluate('byId("fit").click();byId("levels").click();byId("tree").querySelector("li button").click()');
    await until(() => evaluate('!!byId("tree").querySelector("li ul")'));
    await evaluate('byId("levels").click();choose("compare");other.value="Other";search()');
    const expectedDiff = JSON.parse(execFileSync(join(bin,"ucg.exe"),["--db",db,"compare","Demo","Other","Run"])).graph_diff;
    const actualCounts = await evaluate('Object.fromEntries([...document.querySelectorAll("#graphDiff [data-group]")].map(el=>[el.dataset.group,Number(el.dataset.count)]))');
    assert(await evaluate('byId("graphDiff").offsetHeight>0 && !byId("graphDiff").hidden'));
    for (const direction of ["callers","callees"]) {
        for (const group of ["added","not_found_on_right","common","candidates"]) {
            assert.equal(actualCounts[direction+"."+group],expectedDiff[direction][group].length);
            if (group!=="candidates") assert.equal(actualCounts[direction+"."+group],1);
        }
    }
    console.log(JSON.stringify({test:12,actualCounts,cli:expectedDiff}));
    const diffColumn = (side,column) => evaluate('Array.from(document.querySelectorAll("#graphDiff .diffSide")['+side+
        '].querySelectorAll("[data-column='+column+'] > *"),node=>node.dataset.name ? node.dataset.state+":"+node.dataset.name : "gap")');
    assert.deepEqual(await diffColumn(0,"incoming"),["not_found_on_right:FloatCaller","gap","common:IntegerCaller"]);
    assert.deepEqual(await diffColumn(1,"incoming"),["gap","added:Added","common:IntegerCaller"]);
    assert.deepEqual(await diffColumn(0,"outgoing"),["not_found_on_right:Second","gap","common:First"]);
    assert.deepEqual(await diffColumn(1,"outgoing"),["gap","added:Other","common:First"]);
    assert(await evaluate('(()=>{const [left,right]=[...document.querySelectorAll(".diffSide")].map(side=>'+
        '[...side.querySelectorAll(".diffColumn > *")].map(node=>node.getBoundingClientRect().top-side.querySelector(".diffCanvas").getBoundingClientRect().top));'+
        'return left.length===right.length && left.every((top,index)=>Math.abs(top-right[index])<1);})()'),"Rows must align");
    assert.equal(await evaluate('document.querySelectorAll(".diffSide")[0].querySelectorAll("svg path").length'),4);
    await evaluate('document.querySelectorAll(".diffSide")[1].querySelector("[data-column=focus] .diffNode").click()');
    assert(await evaluate('selected>=found.status.boundary && document.querySelectorAll(".diffNode.active").length===1'));
    await evaluate('byId("diffCommonToggle").click()');
    assert.deepEqual(await diffColumn(0,"incoming"),["not_found_on_right:FloatCaller","gap"]);
    await evaluate('byId("diffCommonToggle").click();document.querySelector(".diffNode[data-name=Added]").click()');
    await until(() => evaluate('found?.status.graph_diff?.name==="Added"'));
    assert.deepEqual(await diffColumn(0,"focus"),["gap"]);
    await evaluate('query.value="Run";search()');
    await evaluate('byId("comparison").click()');
    await until(() => evaluate('!!sides.querySelector(".difference")'));
    assert(await evaluate('sides.querySelectorAll("pre")[0].childElementCount===sides.querySelectorAll("pre")[1].childElementCount'));
    await evaluate('modal.close();choose("declarations");search()');
    // Use a fabricated reference so CI never requires a proprietary asset.
    await evaluate('inspectedAsset={file:"Example",nodes:[{function:"Run",node:"SampleCall",export:1}]};search()');
    assert(await evaluate('byId("incoming").innerText.includes("SampleCall")'));
    for (const factor of [1.25,1.5,2]) {
        await command("Emulation.setDeviceMetricsOverride",{width:1920/factor,height:1080/factor,deviceScaleFactor:factor,mobile:false});
        assert(await evaluate('document.documentElement.scrollWidth===document.documentElement.clientWidth'));
    }
    await command("Emulation.clearDeviceMetricsOverride");
    const tree = await command("Accessibility.getFullAXTree");
    assert(tree.nodes.some(node=>node.role.value==="separator" && node.name?.value==="グラフの高さ"));
    await evaluate('label.value="Demo";workspace();choose("declarations");query.value="Run";search()');
    const inspect = (session,name="Run") => JSON.parse(execFileSync(join(bin,"ucg.exe"),["--db",db,"mcp","--brief"],{
        env:{...process.env,USERPROFILE:folder,UCG_SESSION_ID:session,UCG_SESSION_NAME:"Review"},
        input:JSON.stringify({jsonrpc:"2.0",method:"tools/call",id:1,params:{name:"inspect",
            arguments:{items:[{label:"Demo",name,link:true},{label:"Demo",name:"Missing"}]}}})+"\n"
    }));
    const activity = 'api("activity",{label:"Demo"})';
    const evidence = name=>JSON.parse(inspect("disabled",name).result.content[0].text).results[0];
    const citation = evidence("Run").matches[1].link;
    assert.match(citation,/^ucg:\/\/v1\/symbol\?label=Demo&name=Run&mode=declarations&hash=/);
    assert.equal(evidence(citation).linked_match,1);
    assert.equal(evidence(citation.replace(/hash=[^&]+/,"hash="+"0".repeat(64))).status,"missing_reference");
    assert(inspect("disabled",citation.replace("Demo","Other")).error);
    assert(inspect("disabled",citation+"&name=Other").error);
    assert.equal((await evaluate(activity)).events.length,0);
    await evaluate('api("activitySettings",{label:"Demo",enabled:true,readers:false,days:3,capacity:10})');
    inspect("one");inspect("one");inspect("two");
    const log = await evaluate(activity);
    assert.equal(log.events.length,6);
    assert.equal(log.events[1].hits.length,2);
    assert.equal(log.events[1].session,"two");
    assert.equal(log.events[1].batch,log.events[0].batch);
    assert(!JSON.stringify(log).includes("Overloads.cpp"));
    assert(!JSON.stringify(log).includes("First();"));
    await evaluate('byId("activity").open=true');
    await until(()=>evaluate('byId("events").childElementCount===6'));
    await evaluate('byId("sessions").value="one";byId("sessions").onchange()');
    assert.equal(await evaluate('byId("events").childElementCount'),4);
    const event = log.events[1];
    await evaluate('query.value="ucg://v1/activity?label=Demo&id='+event.id+'&batch='+event.batch+'";search()');
    assert.equal(await evaluate('byId("sessions").value'),"two");
    await evaluate('byId("eventInfo").querySelector("button.primary").click()');
    await until(()=>evaluate('!!found && selected!==undefined'));
    await evaluate('selectMatch(1)');
    const link = await evaluate('graphLink("symbol",{...found.lookup,hash:found.rows[1].hash,line:found.rows[1].line,column:found.rows[1].column})');
    await evaluate('query.value='+JSON.stringify(link)+';search()');
    assert.equal(await evaluate('selected'),1);
    await evaluate('query.value='+JSON.stringify(citation)+';search()');
    assert.equal(await evaluate('selected'),1);
    await evaluate('query.value='+JSON.stringify(link.replace(/hash=[^&]+/,"hash="+"0".repeat(64)))+';search()');
    assert(await evaluate('selected===undefined && !byId("notice").hidden'));
    await evaluate('query.value="Run";search()');
    for (const width of [390,320]) {
        await command("Emulation.setDeviceMetricsOverride",{width,height:780,deviceScaleFactor:2,mobile:true});
        assert(await evaluate('document.documentElement.scrollWidth<=window.innerWidth'),"Overflow at "+width);
    }
    await command("Emulation.clearDeviceMetricsOverride");
    for (let index=0;index<3;++index) inspect("three",citation);
    assert.equal((await evaluate(activity)).events.length,10);
    const embeddedActivity = () => {
        const requests = ["Demo","Other"].map((label,id)=>JSON.stringify({id,command:{op:"activity",label}}));
        const [ready,...responses] = String(execFileSync(join(bin,"ucg-desktop.exe"),["--embed","--db",db,"--label","Demo"],{
            env:{...process.env,USERPROFILE:folder,UCG_EMBED_DATA_ONLY:"1"},input:requests.join("\n")+"\n"
        })).trim().split("\n").map(line=>JSON.parse(line));
        assert.deepEqual(ready,{type:"ready",version:1,label:"Demo",dataOnly:true});
        return responses.map(response=>response.data);
    };
    assert.equal(embeddedActivity()[0].events.length,0);
    await evaluate('api("activitySettings",{label:"Demo",enabled:false,readers:true})');
    inspect("disabled");
    const [allowed, denied] = embeddedActivity();
    assert.equal(allowed.events.length,10);
    assert.equal(allowed.events[1].name,"Run");
    assert.equal(denied.error,"wrongLabel");
    assert.equal((await evaluate('api("activitySettings",{label:"Demo",clear:true})')).events.length,0);
    await evaluate('label.value="Other";workspace();choose("declarations");query.value="Run";search()');
    const moveLink = await evaluate('found.rows[0].link');
    assert.match(moveLink,/&identity=/);
    await evaluate('byId("manage").click();byId("freeze").click()');
    await until(()=>evaluate('label.value==="Other@before" && byId("refresh").disabled'));
    await evaluate('byId("manage").click();byId("replacement").value="Baseline";byId("rename").click()');
    await until(()=>evaluate('label.value==="Baseline" && byId("refresh").disabled'));
    const newPath = join(alternateRoot,"Relocated.cpp");
    renameSync(alternate,newPath);
    const reopen = async code => {
        writeFileSync(newPath,code);
        execFileSync(join(bin,"ucg.exe"), ["--db",db,"index","Other",alternateRoot]);
        await evaluate('label.value="Other";workspace();query.value='+JSON.stringify(moveLink)+';search()');
        return evaluate('found.status.reference.resolution');
    };
    assert.equal(await reopen("\nvoid Run(int){}"),"moved");
    assert.equal(await evaluate('selected'),0);
    assert.equal(await reopen("void Run(int){} void Run(float){}"),"candidates");
    assert.equal(await evaluate('selected == null && byId("list").children.length===2'),true);
    assert.equal(await reopen("void Changed(){}"),"not_found");
    await evaluate('byId("exit").click()');
    await testEmbed({bin,db,source,launch,command,evaluate,until});
    console.log("Browser regression checks passed");
} finally {
    if (socket?.readyState === WebSocket.OPEN) {
        // Let Chrome stop its storage processes before removing the temporary profile.
        const closed = once(socket,"close",{signal:AbortSignal.timeout(5000)});
        socket.send(JSON.stringify({id:0,method:"Browser.close"}));
        await closed.catch(() => socket.close());
    }
    socket?.close();
    await delay(500);
    for (const child of children) {
        if (child.exitCode === null && child.pid) {
            const exit = once(child,"exit");
            child.kill();
            await exit;
        }
    }
    await rm(folder,{recursive:true,force:true,maxRetries:10,retryDelay:200});
}
