// Navigation is scoped to one database. Re-run queries so handles never outlive a snapshot.
let timeline = [], cursor = -1, databaseBytes = 0, excerptSize = 12;
const partners = new Map();
function navigation() {
    byId("backNav").disabled = cursor < 1;
    byId("forwardNav").disabled = cursor + 1 >= timeline.length;
}
function rememberView() {
    const view = {label:label.value, name:query.value.trim(), mode, other:other.value};
    if (JSON.stringify(view) === JSON.stringify(timeline[cursor])) return;
    timeline.splice(cursor + 1);
    timeline.push(view);
    if (timeline.length > 100) timeline.shift();
    cursor = timeline.length - 1;
    navigation();
}
async function navigate(step) {
    const view = timeline[cursor + step];
    if (!view) return;
    cursor += step;
    navigation();
    label.value = view.label;
    reset();
    other.value = view.other;
    choose(view.mode);
    query.value = view.name;
    await search();
}
byId("backNav").onclick = () => navigate(-1);
byId("forwardNav").onclick = () => navigate(1);

function loadWorkspace(data) {
    timeline = [];
    cursor = -1;
    navigation();
    databaseBytes = data.bytes;
    if (["code","rider","visual"].includes(data.editor)) byId("editor").value = data.editor;
    const recent = byId("recentDb");
    recent.replaceChildren(new Option(t("recentDb"),""), ...data.recent.map(path => new Option(path,path)));
    recent.hidden = !data.recent.some(path => path !== data.database);
}
byId("editor").onchange = () => api("preference",{editor:byId("editor").value});
byId("recentDb").onchange = async event => {
    const database = event.target.value;
    event.target.value = "";
    if (database) show(await api("recent",{database}));
};
const manager = byId("manager");
byId("manage").onclick = () => {
    const root = roots.find(row => row.label === label.value);
    if (!root) return;
    byId("managed").textContent = root.label;
    const date = root.checked ? new Date(root.checked*1000).toLocaleString(locale) : t("unknown");
    byId("details").textContent = root.root + "\n" + t("checked")+" · "+date+"\n"+t("dbSize")+" · "+
        (databaseBytes/1048576).toFixed(2)+" MiB";
    byId("freshness").textContent = byId("manageError").textContent = "";
    byId("replacement").value = root.label;
    byId("confirmation").value = "";
    byId("remove").disabled = true;
    manager.showModal();
};
byId("confirmation").oninput = () => byId("remove").disabled = byId("confirmation").value !== label.value;
byId("closeManager").onclick = () => manager.close();
for (const op of ["check","remove","rename"]) {
    byId(op).onclick = async () => {
        const actions = manager.querySelectorAll("button");
        for (const item of actions) item.disabled = true;
        byId("manageError").textContent = "";
        try {
            if (op === "check") byId("freshness").textContent = t("checking");
            const data = await api(op,{database:byId("workspace").title,label:label.value,
                replacement:byId("replacement").value,confirm:byId("confirmation").value});
            if (op === "check") byId("freshness").textContent = t(data.fresh ? "clean" : "dirty");
            else {manager.close();show(data);}
        } catch (reason) {
            byId("freshness").textContent = "";
            byId("manageError").textContent = describe(reason);
        } finally {
            for (const item of actions) item.disabled = false;
            byId("confirmation").oninput();
        }
    };
}

byId("more").onclick = () => preview(selected,Math.min(600,excerptSize+50));
byId("copyCode").onclick = async () => {
    await navigator.clipboard.writeText(byId("code").dataset.source);
    byId("copyCode").textContent = t("copied");
    setTimeout(() => byId("copyCode").textContent = t("copyCode"),1400);
};
byId("pair").onclick = async () => {
    const snapshot = found, id = selected;
    if (!partners.has(id)) {
        const result = await api("pair",{id,generation:snapshot.generation});
        if (found !== snapshot || id !== selected) return;
        found.rows[result.id] = result.row;
        partners.set(id,result.id);
        partners.set(result.id,id);
    }
    await preview(partners.get(id));
};

const viewport = byId("graph"), canvas = byId("canvas");
let scale = 1;
function zoom(value) {
    scale = Math.max(.1,Math.min(3,value));
    canvas.style.zoom = scale;
    canvas.style.width = Math.max(viewport.clientWidth,canvas.scrollWidth/2) + "px";
    byId("zoomReset").textContent = Math.round(scale*100)+"%";
    centerGraph();
    draw();
}
byId("zoomOut").onclick = () => zoom(scale/1.2);
byId("zoomIn").onclick = () => zoom(scale*1.2);
byId("zoomReset").onclick = () => zoom(1);
byId("fit").onclick = () => zoom(Math.min(1,viewport.clientWidth/canvas.offsetWidth,viewport.clientHeight/canvas.offsetHeight));
viewport.addEventListener("wheel",event => {
    if (!event.ctrlKey) return;
    event.preventDefault();
    zoom(scale * (event.deltaY < 0 ? 1.1 : 1/1.1));
},{passive:false});
viewport.onpointerdown = event => {
    if (event.target.closest("button") || event.button !== 0) return;
    viewport.setPointerCapture(event.pointerId);
    const x = event.clientX + viewport.scrollLeft, y = event.clientY + viewport.scrollTop;
    viewport.onpointermove = move => {
        viewport.scrollLeft = x - move.clientX;
        viewport.scrollTop = y - move.clientY;
    };
};
viewport.onlostpointercapture = () => viewport.onpointermove = null;

const lookups = new Map();
function neighbors(name) {
    const symbol = name.split(/->|\./).pop();
    if (!lookups.has(symbol)) {
        lookups.set(symbol,api("neighbors",{label:label.value,name:symbol,generation:found.generation}));
    }
    return lookups.get(symbol);
}
async function tooltip(node,name) {
    try {
        const data = await neighbors(name);
        const signatures = data.rows.slice(0,data.count).filter(row => row.kind === "function").map(signature);
        if (signatures.length) node.title = signatures.join("\n");
    } catch { /* The original search action remains available after a stale lookup. */ }
}

// Expand one branch at a time and retain overload choices at every level.
function branch(name,direction,depth) {
    const item = el("li");
    item.append(button(name,()=>jump(name),"plain"));
    if (depth >= 4) return item;
    const expand = button("+",async () => {
        if (item.querySelector("ul")) {
            item.querySelector("ul").remove();
            expand.textContent = "+";
            return;
        }
        expand.disabled = true;
        try {
            const data = await neighbors(name);
            const list = el("ul");
            for (const [id,row] of data.rows.slice(0,data.count).entries()) {
                if (row.kind !== "function") continue;
                const links = direction === "incoming" ? data.graph.incoming : data.graph.byDefinition[id] || [];
                const group = el("li",signature(row)), children = el("ul");
                for (const target of links) {
                    const next = data.rows[target];
                    children.append(branch(direction === "incoming" ? next.caller : next.name,direction,depth+1));
                }
                group.append(children);
                list.append(group);
            }
            if (!list.childElementCount) list.append(el("li", t("noMatches")));
            item.append(list);
            expand.textContent = "−";
        } finally {expand.disabled = false;}
    });
    expand.setAttribute("aria-label",t("deeper")+" "+name);
    item.prepend(expand);
    return item;
}
function levels(open) {
    const tree = byId("tree");
    tree.hidden = !open;
    byId("levels").setAttribute("aria-expanded",String(open));
    tree.replaceChildren();
    if (!open) return;
    tree.append(el("small",t("pathLimit")));
    for (const direction of ["incoming","outgoing"]) {
        const list = el("ul");
        for (const id of found.graph[direction]) {
            const row = found.rows[id];
            list.append(branch(direction === "incoming" ? row.caller : row.name,direction,1));
        }
        tree.append(el("b",t(direction)),list);
    }
}
byId("levels").onclick = () => levels(byId("tree").hidden);
