"use strict";
const byId = id => document.getElementById(id);
const modes = {declarations:"宣言", calls:"呼び出し", related:"関連箇所", compare:"比較"};
const token = location.hash.slice(1) || sessionStorage.getItem("session");
sessionStorage.setItem("session", token);
history.replaceState(null, "", "/");
const query = byId("query"), label = byId("label"), other = byId("other");
let roots = [], mode = "declarations", found, selected, requestId = 0, previewId = 0;
let timer, closed = false;

function el(tag, text, className) {
    const item = document.createElement(tag);
    if (text != null) item.textContent = text;
    if (className) item.className = className;
    return item;
}
function button(text, action, className) {
    const item = el("button", text, className);
    item.type = "button";
    item.onclick = action;
    return item;
}
function error(message) {
    byId("notice").hidden = !message;
    byId("notice").textContent = message;
}
window.onunhandledrejection = event => error(event.reason.message);
async function api(op, args = {}) {
    const response = await fetch("/api", {method:"POST", headers:{"X-Ucg":token},
        body:JSON.stringify({op, ...args})});
    if (!response.ok) throw Error("再起動して接続してください");
    const data = await response.json();
    if (data.error) throw Error(data.error);
    return data;
}
function recent(entries) {
    byId("history").replaceChildren(...entries.map(entry => {
        const item = button(entry.name, () => {
            label.value = entry.label;
            reset();
            other.value = entry.other;
            query.value = entry.name;
            choose(entry.mode);
            search();
        }, "recent");
        item.title = entry.name;
        item.append(el("small", entry.label + "  ·  " + modes[entry.mode]));
        return item;
    }));
}
function choose(key) {
    mode = key;
    byId("modes").replaceChildren(...Object.entries(modes).map(([id, title]) =>
        button(title, () => {
            choose(id);
            if (query.value.trim() && (id !== "compare" || other.value)) search();
            else resetView();
        }, id === key ? "active" : "")));
    other.hidden = key !== "compare";
}
function resetView() {
    requestId++;
    previewId++;
    found = selected = null;
    byId("results").hidden = true;
    byId("welcome").hidden = false;
    byId("status").textContent = "";
    error("");
}
function reset() {
    resetView();
    const root = roots.find(item => item.label === label.value);
    byId("stats").textContent = root ? root.files.toLocaleString() + " ファイル  ·  Clang " + root.units + " 件" : "未登録";
    byId("stats").title = root?.root || "";
    byId("refresh").disabled = !root;
    other.replaceChildren(...roots.filter(item => item !== root).map(item => new Option(item.label)));
    byId("intro").textContent = root ? "シンボルからコードを辿る" : "索引を追加して始めましょう";
    byId("tip").textContent = root ? "関数の宣言を検索すると、呼び出し元と呼び出し先の候補を表示します。" : "プロジェクトやフォルダーを追加するか、既存の DB を開いてください。";
    byId("samples").replaceChildren(...(root ? ["BeginPlay","Tick","SButton::FArguments::Text"].map(name =>
        button(name, () => jump(name))) : [button("＋ 索引を追加", () => byId("add").click(), "primary")]));
}
function show(data) {
    if (data.progress != null) {
        if (!byId("busy").open) byId("busy").showModal();
        byId("progress").textContent = data.progress;
        return;
    }
    if (!data.labels) return;
    byId("busy").close();
    byId("workspace").textContent = byId("workspace").title = data.database;
    const previous = data.selected || label.value;
    roots = data.labels;
    label.replaceChildren(...roots.map(item => new Option(item.label)));
    if (roots.some(item => item.label === previous)) label.value = previous;
    recent(data.history);
    reset();
}
function jump(name) {
    query.value = name.split(/->|\./).pop();
    choose("declarations");
    search();
}
async function search() {
    const current = ++requestId;
    error("");
    byId("status").textContent = "検索中…";
    const data = await api("search", {name:query.value.trim(),label:label.value,mode,other:other.value})
        .catch(reason => {byId("status").textContent = ""; throw reason;});
    if (current !== requestId) return;
    found = data;
    recent(data.history);
    byId("welcome").hidden = true;
    byId("results").hidden = false;
    byId("status").textContent = data.status;
    byId("count").textContent = data.count + " 件";
    byId("list").replaceChildren(...data.rows.slice(0,data.count).map((row,id) => {
        const item = button(row.name, () => preview(id), "entry");
        item.title = row.name;
        item.dataset.id = id;
        item.append(el("small", row.origin + "  ·  " + row.path.split("/").pop() + ":" + row.line));
        return item;
    }));
    byId("map").hidden = !data.graph;
    if (data.graph) graph(data.graph);
    await preview(data.count ? 0 : data.graph?.incoming[0]);
}
function graph(data, page = 0) {
    const size = 3;
    const pages = Math.ceil(Math.max(data.incoming.length, data.outgoing.length) / size);
    byId("pager").hidden = pages < 2;
    byId("page").textContent = (page + 1) + " / " + pages;
    byId("prev").disabled = page === 0;
    byId("next").disabled = page + 1 >= pages;
    byId("prev").onclick = () => graph(data, page - 1);
    byId("next").onclick = () => graph(data, page + 1);
    byId("graph").scrollTop = 0;
    byId("warning").textContent = "構文上の候補 · 同名を含む" + (data.limited || found.status.includes("先頭") ? " · 一部のみ表示" : "");
    for (const [key, title] of [["incoming","呼び出し元"],["focus","検索対象"],["outgoing","呼び出し先"]]) {
        const ids = key === "focus" ? [found.rows.findIndex(row => row.kind === "function")]
            : data[key].slice(page * size, (page + 1) * size);
        const container = byId(key);
        container.replaceChildren();
        if (!ids.length) container.append(el("small", title + (data[key].length ? "は前のページにあります" : "の候補なし")));
        for (const id of ids) {
            const row = found.rows[id];
            const name = key === "focus" ? data.name : key === "incoming" ? row.caller : row.name;
            const node = el("div",null,"node");
            const view = button("", () => preview(id), "name plain");
            view.append(el("span", name, "symbol"));
            view.classList.toggle("active", selected === id);
            view.title = name;
            view.disabled = !row;
            if (row) view.dataset.id = id;
            view.append(el("small", title + (row ? "  ·  L" + row.line : "")));
            node.append(el("em",key === "focus" ? "◎" : "ƒ"),view);
            if (key !== "focus") {
                const link = button("→", () => jump(name), "jump");
                link.title = name + " を検索";
                node.append(link);
            }
            container.append(node);
        }
    }
    requestAnimationFrame(draw);
}
function draw() {
    const canvas = byId("canvas").getBoundingClientRect();
    if (!canvas.width) return;
    const svg = byId("edges");
    svg.replaceChildren();
    const center = document.querySelector("#focus .node").getBoundingClientRect();
    for (const node of document.querySelectorAll("#incoming .node,#outgoing .node")) {
        const rect = node.getBoundingClientRect();
        const [left,right] = rect.left < center.left ? [rect,center] : [center,rect];
        const start = left.right-canvas.left, end = right.left-canvas.left;
        const from = left.top+left.height/2-canvas.top, to = right.top+right.height/2-canvas.top;
        const mid = (start+end)/2;
        const curve = document.createElementNS(svg.namespaceURI,"path");
        curve.setAttribute("d","M"+start+" "+from+" C"+mid+" "+from+" "+mid+" "+to+" "+(end-2)+" "+to+" m-6 -4 l6 4 -6 4");
        curve.setAttribute("stroke","#8f85df");
        curve.setAttribute("stroke-width","1.6");
        curve.setAttribute("fill","none");
        svg.append(curve);
    }
}
new ResizeObserver(draw).observe(byId("canvas"));
async function preview(id) {
    const current = ++previewId;
    const row = found.rows[id], code = byId("code");
    selected = id;
    document.querySelectorAll("[data-id]").forEach(item => item.classList.toggle("active", Number(item.dataset.id) === id));
    byId("file").textContent = row ? row.path.split("/").pop() + "  ·  L" + row.line : "ソース";
    byId("path").textContent = row?.path || "";
    byId("copy").disabled = !row;
    byId("open").disabled = true;
    code.replaceChildren();
    if (!row) {code.textContent = "   表示できる候補がありません";return;}
    const result = await api("preview",{generation:found.generation,id}).catch(reason => ({error:reason.message}));
    if (current !== previewId) return;
    if (result.error) {code.textContent = result.error;return;}
    byId("open").disabled = false;
    for (const line of result.source.split("\r\n")) {
        const match = line.match(/^([> ]) +(\d+)  (.*)$/);
        if (!match) continue;
        const block = el("div",null,match[1] === ">" ? "target" : "");
        block.append(el("span",match[2]),document.createTextNode(match[3]));
        code.append(block);
    }
    code.scrollTop = (code.querySelector(".target")?.getBoundingClientRect().top || 0) - code.getBoundingClientRect().top + code.scrollTop - 75;
    code.scrollLeft = 0;
}
async function heartbeat() {
    if (closed) return;
    try {show(await api("poll"));}
    catch (reason) {byId("busy").close();error(reason.message);}
    timer = setTimeout(heartbeat,byId("busy").open ? 400 : 15000);
}
async function index(op) {
    error("");
    show(await api(op,{label:op === "index" ? byId("newLabel").value : label.value,path:byId("source").value}));
    clearTimeout(timer);
    heartbeat();
}
label.onchange = reset;
other.onchange = () => query.value && search();
byId("search").onsubmit = event => {event.preventDefault();search();};
byId("clear").onclick = async () => {await api("clear");recent([]);};
byId("db").onclick = async () => show(await api("database"));
byId("asset").onclick = () => byId("blueprint").showModal();
byId("dismiss").onclick = () => byId("blueprint").close();
byId("browse").onclick = async () => {
    const {path} = await api("asset");
    if (path) {
        byId("assetPath").value = path;
        byId("inspect").requestSubmit();
    }
};
let assetRequest = 0;
byId("assetPath").oninput = () => {
    assetRequest++;
    byId("nodes").replaceChildren();
    byId("filter").hidden = true;
    byId("summary").textContent = "";
};
byId("inspect").onsubmit = async event => {
    event.preventDefault();
    byId("assetPath").oninput();
    const current = assetRequest;
    const summary = byId("summary"), filter = byId("filter");
    summary.textContent = "アセットを読み込んでいます…";
    try {
        const data = await api("blueprint", {path:byId("assetPath").value});
        if (current !== assetRequest) return;
        summary.textContent = "関数呼び出しノード " + data.call_nodes.length + " 件  ·  未読 " + data.skipped.length
            + " 件  ·  実行経路は未確認。" + (label.value ? " 選択すると名前で C++ を検索します。" : "");
        filter.hidden = !data.call_nodes.length;
        filter.value = "";
        filter.oninput = () => {
            const matches = data.call_nodes.filter(row => row.function.toLowerCase().includes(filter.value.toLowerCase()));
            byId("nodes").replaceChildren(...matches.slice(0,500).map(row => {
                const item = button(row.function, () => {
                    byId("blueprint").close();
                    jump(row.function);
                }, "entry");
                item.disabled = !label.value;
                item.append(el("small", (row.owner || (row.self_context ? "Self" : "所有者未確認")) + "  ·  " + row.node + "  ·  #" + row.export));
                return item;
            }));
            if (matches.length > 500) byId("nodes").append(el("small","先頭500件を表示中。関数名を絞り込んでください。"));
        };
        filter.oninput();
    } catch (reason) {
        if (current === assetRequest) summary.textContent = reason.message;
    }
};
byId("open").onclick = () => api("editor",{generation:found.generation,id:selected,editor:byId("editor").value});
byId("copy").onclick = async () => {
    await navigator.clipboard.writeText(found.rows[selected].path);
    byId("copy").textContent = "コピーしました";
    setTimeout(() => byId("copy").textContent = "パスをコピー",1400);
};
byId("add").onclick = () => byId("dialog").showModal();
byId("back").onclick = () => byId("dialog").close();
byId("pick").onclick = async () => {
    const {path} = await api("source");
    if (path) {
        byId("source").value = path;
        byId("newLabel").value = path.split(/[\\/]/).pop().replace(/\.[^.]+$/,"");
    }
};
byId("refresh").onclick = () => index("refresh");
byId("create").onsubmit = event => {event.preventDefault();byId("dialog").close();index("index");};
byId("busy").oncancel = event => event.preventDefault();
byId("cancel").onclick = async () => show(await api("cancel"));
byId("fold").onclick = () => {
    const graph = byId("graph");
    graph.hidden = !graph.hidden;
    byId("fold").textContent = graph.hidden ? "展開" : "折りたたむ";
};
byId("exit").onclick = async () => {
    await api("close");
    closed = true;
    clearTimeout(timer);
    document.body.replaceChildren(el("main","接続を終了しました。このタブを閉じてください。"));
};
document.onkeydown = event => {
    if (event.ctrlKey && event.key.toLowerCase() === "k") {
        event.preventDefault();
        query.focus();
        query.select();
    }
};
choose(mode);
byId("intro").textContent = "索引を読み込んでいます…";
api("init").then(data => {show(data);heartbeat();});
