// Black-box release checks using only public commands and synthetic C++.
import assert from "node:assert/strict";
import {execFileSync,spawnSync} from "node:child_process";
import {mkdtempSync,writeFileSync,renameSync,rmSync} from "node:fs";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";
const exe=resolve(process.argv[2]), root=mkdtempSync(join(tmpdir(),"ucg-diff-"));
const db=join(root,"test.db"), args=["--db",db];
const run=(...cmd)=>JSON.parse(execFileSync(exe,[...args,...cmd]));
const inspect=name=>run("inspect",JSON.stringify({label:"game",name,link:true})).results[0];
const before="game@before", compare=(right="game")=>run("compare",before,right,"Run").graph_diff;
const results={};
try {
    const original=join(root,"Original.cpp"), moved=join(root,"Moved.cpp");
    const code="void Target(){}\nvoid Run(){Target();}\nvoid Caller(){Run();}\n";
    const refresh=()=>run("index","game",root);
    writeFileSync(original,code);
    refresh();
    const link=inspect("Run").matches[0].link;
    const legacy=link.split("&identity=")[0];
    assert.notEqual(legacy,link);
    assert.equal(inspect(legacy).linked_match,0);
    results[4]={legacy,verified:true};
    run("freeze","game",before);
    assert(run("list").labels.find(row=>row.label===before).frozen);
    renameSync(original,moved);
    writeFileSync(moved,"\n"+code);
    refresh();
    const reopened=inspect(link);
    assert.equal(reopened.resolution,"moved");
    assert.equal(reopened.linked_match,0);
    assert.equal(inspect(legacy).status,"missing_reference");
    const files=run("inspect",JSON.stringify({label:"game",name:link})).files;
    assert.match(files[reopened.matches[0].file],/Moved\.cpp$/);
    results[1]={original,link,files,reopened};
    const same=compare(before);
    for(const group of [same.callers,same.callees]){
        assert.equal(group.added.length+group.not_found_on_right.length,0);
        assert.equal(group.common.length,1);
    }
    results[5]=same;
    const change=compare();
    assert.equal(change.symbol.path_changed,true);
    for(const group of [change.callers,change.callees]){
        assert.equal(group.common.length,1);
        assert.equal(group.added.length+group.not_found_on_right.length,0);
    }
    results[7]=change;
    writeFileSync(moved,code+"void Extra(){Run();}\n");
    refresh();
    const addition=compare();
    assert.deepEqual(addition.callers.added.map(item=>item.name),["Extra"]);
    results[6]=addition;
    const message={jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"graph_diff",
        arguments:{left:before,right:"game",name:"Run"}}};
    const reply=JSON.parse(execFileSync(exe,[...args,"mcp"],{input:JSON.stringify(message)+"\n"}));
    assert.deepEqual(JSON.parse(reply.result.content[0].text),addition);
    assert.deepEqual(run("graph-diff",before,"game","Run"),addition);
    for(const cmd of [["watch",before,"--once"],["index",before,root],["rebuild",before],
        ["analyze",before,moved],["freeze","game",before]]){
        const attempt=spawnSync(exe,[...args,...cmd],{encoding:"utf8"});
        assert.notEqual(attempt.status,0);
        assert.match(attempt.stderr,/frozen|duplicate/i);
    }
    assert.deepEqual(compare(),addition);
    results[11]="watch, index, rebuild, analyze, overwrite rejected";
    run("analyze","game",moved);
    const mixed=compare();
    assert(mixed.mode_mismatch);
    results[10]=mixed;
    run("freeze","game","semantic");
    const semanticLink=inspect("Run").matches[0].link;
    assert.equal(semanticLink.split("&identity=")[1].split(".")[2].length,64);
    writeFileSync(moved,code+"void Run(float){}\nvoid Run(int){}\n");
    refresh();
    const overload=compare();
    assert(overload.symbol.candidates.length>=2);
    results[8]=overload.symbol;
    const ambiguous=inspect(link);
    assert.equal(ambiguous.resolution,"candidates");
    assert.equal(ambiguous.linked_match,undefined);
    assert(ambiguous.matches.length>=2);
    results[2]=ambiguous;
    writeFileSync(moved,"void Renamed(){}");
    refresh();
    assert.equal(inspect(link).resolution,"not_found");
    results[3]=inspect(link);
    assert.equal(compare().symbol.status,"not_found_on_right");
    results[9]=compare();
    assert.equal(run("compare","semantic","semantic","Run").graph_diff.left.mode,"clang");
    writeFileSync(moved,code+Array.from({length:15},(_,i)=>"void Use"+i+"(){Run();}").join("\n"));
    refresh();
    assert.equal(compare().callers.added.length,15);
    run("analyze","game",moved);
    assert.equal(inspect(semanticLink).resolution,"moved");
    writeFileSync(moved,"struct Base{}; struct Child : Base {};");
    refresh();
    run("freeze","game","types");
    writeFileSync(moved,"struct Other{}; struct Child : Other {};");
    refresh();
    const related=run("compare","types","game","Child").graph_diff.related;
    assert.equal(related.added.length,1);
    assert.equal(related.not_found_on_right.length,1);
    run("index","project",root,"--engine","types");
    const frozen=run("freeze","project","snapshot");
    assert.equal(frozen.engine,"snapshot@engine");
    const labels=run("list").labels;
    assert(labels.find(row=>row.label==="snapshot").frozen);
    assert(labels.find(row=>row.label===frozen.engine).frozen);
    results.additional={related,frozen,semanticLink};

    // A declaration and its body are distinct destinations, even with identical signatures.
    const header=join(root,"Handler.h");
    const declarations="struct Handler { void Execute(); void Local(); };";
    const implementation="void Handler::Execute(){}\nvoid Handler::Local(){this->Execute();}\n"+
        "void Direct(){Handler::Execute();}\nvoid Typed(){Handler item; item.Execute();}\n"+
        "void Other(){OnComplete.Execute();}\nvoid Pointer(){Pending->Execute();}\n";
    writeFileSync(header,declarations);
    writeFileSync(moved,implementation);
    refresh();
    const symbol="Handler::Execute";
    const pins=inspect(symbol).matches;
    assert.equal(pins.length,2);
    run("freeze","game","handlers");
    writeFileSync(header,"\n"+declarations);
    writeFileSync(moved,"\n"+implementation);
    refresh();
    const edges=run("graph-diff","handlers","game",symbol).callers;
    assert.deepEqual(edges.common.map(row=>row.name),["Direct","Handler::Local","Typed"]);
    for(const caller of ["Other","Pointer"]) {
        assert(edges.candidates.some(row=>row.name===caller));
    }
    for(const pin of pins){
        const opened=inspect(pin.link);
        assert.equal(opened.resolution,"moved");
        assert.equal(opened.matches[opened.linked_match].definition,pin.definition);
    }
    console.log(JSON.stringify(results,null,2));
} finally {
    rmSync(root,{recursive:true,force:true,maxRetries:5});
}
