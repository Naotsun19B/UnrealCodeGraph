// The timeline is a record of returned evidence, not a record of the user's prompts.
const activityView = (() => {
    const panel = byId("activity"), sessions = byId("sessions"), slider = byId("timeActivity");
    const events = byId("events"), info = byId("eventInfo"), stats = byId("activityStats");
    const filter = byId("filterActivity"), play = byId("playActivity"), live = byId("liveActivity");
    const options = byId("logOptions");
    options.hidden = embedded;
    let all = [], rows = [], epoch = 0, enabled = false, playing, active, latest = -1;
    const marks = new Map();
    const key = row => JSON.stringify([row.session,row.tool,row.name,row.to,row.mode,row.calls]);
    const title = row => (row.title || row.client || t("sessions")) + " · " +
        (row.session.startsWith("connection-") ? t("connection") + " " : "") + row.session.slice(-10);
    const time = row => new Date(row.time).toLocaleString(locale);
    function mark(node) {
        const order = marks.get(node.dataset.symbol);
        if (order) node.dataset.step = order;
        else delete node.dataset.step;
    }
    function stop() {
        clearInterval(playing);
        playing = null;
        play.textContent = t("playActivity");
    }
    function select(index, reveal = false) {
        const previousAgent = active?.agent || "";
        active = rows[index];
        marks.clear();
        slider.value = index;
        info.replaceChildren();
        if (previousAgent !== (active?.agent || "")) transport.session?.(active?.agent || "");
        if (active) {
            let step = 0;
            for (const row of rows.slice(0,index+1)) {
                if (row.session !== active.session) continue;
                step++;
                if (row.name) marks.set(row.name,step);
            }
            const open = name => {
                query.value = name;
                query.setCustomValidity("");
                choose(active.calls && name===active.name ? "calls" : "declarations");
                return search();
            };
            const actions = el("div",null,"tools");
            if (!embedded) actions.append(button(t("copyLink"), event=>copyGraphLink(event.currentTarget,
                graphLink("activity",{id:active.id,batch:active.batch}))));
            if (active.name) actions.append(button(t("showGraph"),()=>open(active.name),"primary"));
            if (active.to) actions.append(button(active.to,()=>open(active.to)));
            info.append(el("strong",title(active)),el("small",time(active)+" · "+active.tool+
                " · "+active.ms+" ms · "+active.bytes+" B · "+t("generation")+" "+(active.generation ?? "—")),
                el("div",[active.name,active.to].filter(Boolean).join(" → ")),
                el("small",[active.status,active.fallback?t("needsCheck"):"",active.mode,
                    active.calls?t("calls"):"",active.steps!=null?"↳ "+active.steps:""].filter(Boolean).join(" · ")),actions);
            for (const hit of active.hits) {
                const text = [hit.name,hit.line?"L"+hit.line:"",hit.target,hit.resolution,
                    hit.definition===true?t("definition"):"",hit.stale?t("stale"):""].filter(Boolean).join(" · ");
                info.append(el("div",text,"activityHit"));
            }
        }
        for (const node of document.querySelectorAll("#canvas .node")) mark(node);
        for (const item of events.children) item.setAttribute("aria-current",String(item.dataset.event===String(active?.id)));
        if (reveal) events.querySelector('[aria-current="true"]')?.scrollIntoView({block:"nearest"});
    }
    function render() {
        stop();
        const selectedSession = sessions.value;
        const names = new Map(all.map(row=>[row.session,title(row)]));
        sessions.replaceChildren(new Option(t("allSessions"),""),...[...names].map(([id,name])=>new Option(name,id)));
        sessions.value = names.has(selectedSession) ? selectedSession : "";
        const totals = new Map();
        for (const row of all) totals.set(key(row),(totals.get(key(row))||0)+1);
        rows = all.filter(row=>(!sessions.value || row.session===sessions.value) &&
            (filter.value==="all" || (filter.value==="repeat" ? totals.get(key(row))>1 : row.fallback || row.status==="error"))).reverse();
        const calls = [...new Map(rows.map(row=>[row.batch,row])).values()];
        const sum = field => calls.reduce((total,row)=>total+row[field],0);
        stats.textContent = [t(enabled?"logging":"notLogging"),t("usage",{
            count:calls.length,items:rows.length,ms:sum("ms"),bytes:sum("bytes"),
            fallback:rows.filter(row=>row.fallback).length,
            clang:rows.filter(row=>row.hits.some(hit=>hit.target)||row.status==="static_path").length,
            repeat:rows.length-new Set(rows.map(key)).size})].join(" · ");
        events.replaceChildren(...[...rows].reverse().map(row=>{
            const item = button(row.name || row.tool,()=>{stop();select(rows.indexOf(row));},"activityRow");
            item.dataset.event = row.id;
            item.append(el("small",time(row)+" · "+row.tool+" · "+row.status+" · "+row.count));
            return item;
        }));
        slider.max = Math.max(0,rows.length-1);
        play.disabled = slider.disabled = !rows.length;
        select(rows.length-1);
    }
    async function refresh(settings) {
        if (!panel.open || !label.value) return;
        const serial = ++epoch;
        const data = await api(settings?"activitySettings":"activity",{label:label.value,...settings});
        if (serial!==epoch || !panel.open) return;
        for (const control of byId("logSettings").elements) control.disabled = false;
        if (settings || latest<0) {
            byId("recordActivity").checked = data.enabled;
            byId("readActivity").checked = data.readers;
            byId("keepCount").value = data.capacity;
            byId("keepDays").value = data.days;
        }
        const newest = data.events[0]?.id || 0;
        if (!settings && newest===latest && enabled===data.enabled && all.length===data.events.length) return;
        all = data.events;
        enabled = data.enabled;
        latest = newest;
        render();
    }
    function reset() {
        ++epoch;
        all = []; latest = -1; enabled = false;
        stop();
        select(-1);
        for (const control of byId("logSettings").elements) control.disabled = true;
        byId("logSettings").reset();
        events.replaceChildren(); sessions.replaceChildren(); stats.textContent = "";
        panel.hidden = !label.value;
        if (panel.open) refresh().catch(error);
    }
    panel.ontoggle = reset;
    sessions.onchange = filter.onchange = render;
    slider.oninput = () => {stop();select(Number(slider.value),true);};
    live.onclick = () => {
        const resume = live.getAttribute("aria-pressed")!=="true";
        live.setAttribute("aria-pressed",String(resume));
        if (resume) refresh().catch(error);
    };
    play.onclick = () => {
        if (playing) return stop();
        if (Number(slider.value)>=rows.length-1) select(0,true);
        play.textContent = t("pauseActivity");
        playing = setInterval(()=>{
            if (Number(slider.value)>=rows.length-1) return stop();
            select(Number(slider.value)+1,true);
        },1200);
    };
    byId("logSettings").onsubmit = event => {
        event.preventDefault();
        refresh({enabled:byId("recordActivity").checked,readers:byId("readActivity").checked,
            days:Number(byId("keepDays").value),capacity:Number(byId("keepCount").value)}).catch(error);
    };
    byId("deleteActivity").onclick = () => {
        if (confirm(t("confirmDelete"))) refresh({clear:true}).catch(error);
    };
    setInterval(()=>{
        if (panel.open && !document.hidden && !playing && live.getAttribute("aria-pressed")==="true")
            refresh().catch(error);
    },3000);
    async function locate(link) {
        if (!panel.open) {
            await new Promise(resolve=>{
                panel.addEventListener("toggle",resolve,{once:true});
                panel.open = true;
            });
        }
        await refresh();
        const row = all.find(item=>String(item.id)===link.id && item.batch===link.batch);
        if (!row) throw Error("badLink");
        sessions.value = row.session;
        filter.value = "all";
        render();
        select(rows.indexOf(row),true);
        error("");
    }
    return {reset,mark,locate};
})();
