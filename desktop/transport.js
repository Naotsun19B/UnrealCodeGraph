// The standalone session secret never enters a hosted document.
function browserTransport() {
    const token = location.hash.slice(1) || sessionStorage.getItem("session");
    sessionStorage.setItem("session", token);
    history.replaceState(null, "", "/");
    return {
        async request(command) {
            const response = await fetch("/api", {method:"POST", headers:{"X-Ucg":token},
                body:JSON.stringify(command)}).catch(() => {throw Error("restart");});
            if (!response.ok) throw Error("restart");
            return response.json();
        },
        async start() { show(await api("init")); heartbeat(); },
        reset() {},
        select() {}
    };
}

// The parent transfers one private port after the sandboxed document loads.
// No window messages are accepted after this handshake.
function panelTransport() {
    const pending = new Map(), share = byId("share");
    let port, serial = 0, selection = null;
    function request(command) {
        if (["language","theme"].includes(command.op)) return Promise.resolve({});
        if (!port) return Promise.reject(Error("restart"));
        return new Promise((resolve,reject) => {
            const id = ++serial;
            const timer = setTimeout(() => {
                pending.delete(id);
                reject(Error("restart"));
            },60000);
            pending.set(id, data => {clearTimeout(timer);resolve(data);});
            port.postMessage({type:"request",id,command});
        });
    }
    function reset() {
        if (selection) port.postMessage({type:"selected",reference:null});
        selection = null;
        share.disabled = true;
    }
    function select(reference) {
        if (!reference?.kind || !reference.name) return;
        selection = {generation:found.generation,id:selected,lookup:found.lookup};
        share.disabled = false;
        port.postMessage({type:"selected",reference:{...reference,lookup:selection.lookup}});
    }
    share.onclick = async event => {
        if (!event.isTrusted || !selection || share.disabled) return;
        const current = selection;
        share.disabled = true;
        try {
            const reference = await api("reference",{generation:current.generation,id:current.id});
            if (current===selection) port.postMessage({type:"share",reference:{...reference,lookup:current.lookup}});
        } catch (reason) {
            if (current===selection) {reset();error(reason);}
        } finally {
            if (current===selection) share.disabled = false;
        }
    };
    async function receive({data}) {
        if (data?.type==="result") {
            const finish = pending.get(data.id);
            pending.delete(data.id);
            if (finish) finish(data.data);
            return;
        }
        if (data?.type!=="open" || !initialized) return;
        const ref = data.reference;
        const name = ref?.lookup?.name ?? ref?.name;
        const mode = ref?.lookup?.mode ?? "declarations";
        if (typeof name!=="string" || !name.trim() || name.length>2048 || !modes.includes(mode) ||
            (ref.version!==undefined && ref.version!==1) ||
            (ref.label!==undefined && ref.label!==label.value)) {
            port.postMessage({type:"rejected",reason:"invalidReference"});
            return;
        }
        query.value = name.trim();
        query.setCustomValidity("");
        choose(mode);
        await search(ref);
    }
    async function connect(event) {
        if (event.source!==parent || parent===window || event.data?.type!=="ucg.connect" ||
            event.data.version!==1 || event.ports.length!==1 || port) return;
        window.removeEventListener("message",connect);
        port = event.ports[0];
        port.onmessage = receive;
        if (["ja","en"].includes(event.data.locale)) locale = event.data.locale;
        if (["light","dark","system"].includes(event.data.theme)) themeState.preference = event.data.theme;
        applyTheme();
        paintLanguage();
        show(await api("init"));
        share.hidden = false;
        port.postMessage({type:"initialized",version:1,label:label.value});
    }
    function reject(reason) {
        port.postMessage({type:"rejected",reason});
    }
    return {request,reset,select,reject,session(agent) {
        port?.postMessage({type:"activitySession",agent});
    },start() {window.addEventListener("message",connect);}};
}
const transport = embedded ? panelTransport() : browserTransport();
