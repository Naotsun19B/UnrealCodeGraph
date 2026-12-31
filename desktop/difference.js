// Two graphs share one row order: a neighbor found on one side only leaves a gap on the other.
const diffRowHeight = 56, diffRowLimit = 60, diffGutter = 40;
const diffGroups = {added:"diffAdded",not_found_on_right:"diffMissing",candidates:"diffCandidates",common:"diffCommon"};
const diffSigns = {added:"+",not_found_on_right:"−",candidates:"?",common:""};
let showsCommon = true;

// Candidates of one spelling share rows by position only. The "?" keeps that from reading as a match.
function diffRows(groups) {
    const candidates = new Map();
    for (const item of groups.candidates) {
        if (!candidates.has(item.name)) candidates.set(item.name,{left:[],right:[]});
        candidates.get(item.name)[item.side].push(item);
    }
    const uncertain = [...candidates.values()].flatMap(({left,right}) =>
        Array.from({length:Math.max(left.length,right.length)},(_,index) =>
            ({state:"candidates",left:left[index],right:right[index]})));
    return [
        ...groups.not_found_on_right.map(left => ({state:"not_found_on_right",left})),
        ...groups.added.map(right => ({state:"added",right})),
        ...uncertain.filter(row => !row.left || !row.right),
        ...uncertain.filter(row => row.left && row.right),
        ...groups.common.map(right => ({state:"common",
            left:{...right,path:right.before_path,line:right.before_line},right}))
    ];
}
// Bases lead into a type and derived types lead out, as in the related graph.
function diffColumns(diff) {
    const related = prefix => Object.fromEntries(Object.keys(diffGroups).map(key =>
        [key,diff.related[key].filter(item => item.name.startsWith(prefix))]));
    const columns = {
        incoming:[...diffRows(diff.callers),...diffRows(related("base: "))],
        focus:diffRows(diff.symbol),
        outgoing:[...diffRows(diff.callees),...diffRows(related("derived: "))]
    };
    let hidden = 0;
    for (const key of ["incoming","focus","outgoing"]) {
        const rows = columns[key].filter(row => showsCommon || key==="focus" || row.state!=="common");
        hidden += Math.max(0,rows.length-diffRowLimit);
        columns[key] = rows.slice(0,diffRowLimit);
    }
    return {columns,hidden};
}
function followDiff(name) {
    query.setCustomValidity("");
    query.value = name.replace(/^(?:base|derived): /,"");
    return search();
}
// Only the compared symbol has source rows. A neighbor becomes the next symbol to compare.
function diffNode(row,sideName,isFocus) {
    const item = row[sideName];
    if (!item) {
        const gap = el("div",null,"diffGap");
        gap.setAttribute("aria-hidden","true");
        return gap;
    }
    const spelling = item.name+(item.parameters || "")+(item.qualifiers ? " "+item.qualifiers : "");
    const location = item.path ? item.path.split(/[\\/]/).pop()+(item.line ? ":"+item.line : "") : "";
    const id = isFocus ? found.rows.findIndex((fact,index) => index<found.count &&
        (index<found.status.boundary)===(sideName==="left") && fact.name===item.name &&
        fact.path===item.path && fact.line===item.line) : -1;
    const node = button(null,() => isFocus ? selectMatch(id) : followDiff(item.name),"diffNode");
    node.disabled = isFocus && id<0;
    node.dataset.state = row.state;
    node.dataset.name = item.name;
    if (isFocus && id>=0) {
        node.dataset.id = id;
        node.classList.toggle("active",id===selected);
        node.setAttribute("aria-current",String(id===selected));
    }
    const sign = el("span",diffSigns[row.state],"diffSign");
    sign.setAttribute("aria-hidden","true");
    node.append(sign,el("span",spelling,"diffName"),el("small",[location,item.path_changed ? t("diffPath") : ""].filter(Boolean).join(" · ")));
    node.title = [spelling,item.path,isFocus ? "" : t("diffFollow",{name:item.name})].filter(Boolean).join("\n");
    node.setAttribute("aria-label",[t(diffGroups[row.state]),spelling,location].filter(Boolean).join(" · "));
    return node;
}
// Rows have a fixed height, so edges need no measurement and survive zoom and hidden panels.
// Columns start at the top, which keeps the symbol next to the changes in a long list.
function diffEdges(rows,sideName,height,focus,isIncoming) {
    const namespace = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(namespace,"svg");
    svg.setAttribute("viewBox","0 0 "+diffGutter+" "+height);
    svg.setAttribute("width",diffGutter);
    svg.setAttribute("height",height);
    svg.setAttribute("aria-hidden","true");
    rows.forEach((row,index) => {
        if (!row[sideName]) return;
        const position = (index+.5)*diffRowHeight, half = diffGutter/2;
        const [from,to] = isIncoming ? [position,focus] : [focus,position];
        const curve = document.createElementNS(namespace,"path");
        curve.setAttribute("d","M0 "+from+" C"+half+" "+from+" "+half+" "+to+" "+(diffGutter-2)+" "+to+" m-5 -4 l5 4 -5 4");
        curve.dataset.state = row.state;
        svg.append(curve);
    });
    return svg;
}
function diffSide(columns,sideName,title) {
    const container = el("section",null,"diffSide"), viewport = el("div",null,"diffView"), canvas = el("div",null,"diffCanvas");
    const height = diffRowHeight*Math.max(1,...Object.values(columns).map(rows => rows.length));
    const focus = diffRowHeight*Math.max(1,columns.focus.length)/2;
    canvas.style.setProperty("--diff-row",diffRowHeight+"px");
    canvas.style.setProperty("--diff-gutter",diffGutter+"px");
    canvas.style.height = height+"px";
    for (const key of ["incoming","focus","outgoing"]) {
        const rows = columns[key], column = el("div",null,"diffColumn");
        column.dataset.column = key;
        column.append(...rows.map(row => diffNode(row,sideName,key==="focus")));
        if (!rows.length) column.append(el("small",t("diffEmpty")));
        if (key==="outgoing") canvas.append(diffEdges(rows,sideName,height,focus,false));
        canvas.append(column);
        if (key==="incoming") canvas.append(diffEdges(rows,sideName,height,focus,true));
    }
    viewport.tabIndex = 0;
    viewport.setAttribute("role","region");
    viewport.setAttribute("aria-label",t("diffGraph",{label:title}));
    viewport.append(canvas);
    container.append(el("h3",title),viewport);
    return {container,viewport};
}
function diffGraphs(diff) {
    const {columns,hidden} = diffColumns(diff);
    const graphs = el("div",null,"diffGraphs");
    const views = [["left","before"],["right","after"]].map(([key,caption]) => {
        const {container,viewport} = diffSide(columns,key,t(caption)+" · "+diff[key].label);
        graphs.append(container);
        return viewport;
    });
    for (const [index,view] of views.entries()) view.onscroll = () => {
        const target = views[1-index];
        target.scrollTop = view.scrollTop;
        target.scrollLeft = view.scrollLeft;
    };
    return {graphs,hidden};
}
// Use the same groups as the CLI. Names and paths are untrusted index data.
function renderGraphDiff(diff) {
    const panel = byId("graphDiff");
    const isListOpen = panel.querySelector(".diffList")?.open;
    panel.hidden = !diff;
    panel.replaceChildren();
    if (!diff) return;
    const states = {not_found_on_right:"diffMissing",not_found_on_left:"diffLeft",
        not_found:"diffNeither",common:"diffCommon",candidates:"diffCandidates"};
    panel.append(el("h2", t("diffHeading")+" · "+diff.name+" · "+t(states[diff.symbol.status])+
        (diff.symbol.path_changed ? " · "+t("diffPath") : "")));
    const modes = [diff.left,diff.right].map(side=>side.label+" · "+
        (side.mode==="clang"?"Clang":side.mode)+" · "+t("diffFallback")+" "+
        t(side.fallback?"diffYes":"diffNo")+(side.truncated?t("limited"):""));
    panel.append(el("small",modes.join(" → ")));
    if (diff.mode_mismatch) panel.append(el("strong"," ⚠ "+t("diffMode")));

    const {graphs,hidden} = diffGraphs(diff);
    const legend = el("div",null,"diffLegend");
    for (const key of ["added","not_found_on_right","candidates"]) {
        const entry = el("span",diffSigns[key]+" "+t(diffGroups[key]));
        entry.dataset.state = key;
        legend.append(entry);
    }
    const toggle = el("input"), caption = el("label");
    toggle.type = "checkbox";
    toggle.id = "diffCommonToggle";
    toggle.checked = showsCommon;
    toggle.onchange = () => {
        showsCommon = toggle.checked;
        renderGraphDiff(diff);
        byId("diffCommonToggle").focus();
    };
    caption.append(toggle,t("diffShowCommon"));
    legend.append(caption);
    if (hidden) legend.append(el("small",t("diffHidden",{count:hidden})));
    panel.append(legend,graphs);

    const list = el("details",null,"diffList");
    list.open = Boolean(isListOpen);
    list.append(el("summary",t("diffList")));
    for (const [key,title] of Object.entries({symbol:"diffSymbols",callers:"diffCallers",callees:"diffCallees",related:"diffRelated"})) {
        const row = el("div");
        row.append(el("strong",t(title)));
        for (const [group,caption] of Object.entries(diffGroups)) {
            const items = diff[key][group], cell = el(items.length?"details":"span");
            cell.dataset.group = key+"."+group;
            cell.dataset.count = items.length;
            cell.append(el(items.length?"summary":"small",t(caption)+" · "+items.length));
            for (const item of items) {
                const name = (item.side ? diff[item.side].label+" · " : "")+item.name+(item.parameters||"")+" "+(item.qualifiers||"");
                cell.append(el("div",name));
                if (item.path_changed) cell.append(el("small",t("diffPath")+" · "+item.before_path+" → "+item.path));
            }
            row.append(cell);
        }
        list.append(row);
    }
    panel.append(list);
}
