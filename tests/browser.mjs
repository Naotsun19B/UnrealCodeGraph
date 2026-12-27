// Exercise the actual loopback server in a disposable Chrome profile. Node 22+.
import assert from "node:assert/strict";
import {testEmbed} from "./embed.mjs";
import {spawn, execFileSync} from "node:child_process";
import {mkdtempSync, writeFileSync, readFileSync} from "node:fs";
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
    const alternate = join(folder,"Alternate.cpp");
    writeFileSync(alternate, "void Run(int){Other();}\n");
    execFileSync(join(bin,"ucg.exe"), ["--db",db,"index","Other",alternate]);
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
