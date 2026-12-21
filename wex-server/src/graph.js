"use strict";
const el = id => document.getElementById(id);
const nodes = Array.from({length:100}, (_, i) => "b" + (1+Math.floor(i/20)) + "c" + (1+i%20));
const spec = {
    format:"fixed-pulse-v1", nodes, source:nodes[0], amount:1, route:"copy", rounds:100,
    observers:nodes.filter((_, i) => i%20 === 19),
    edges:nodes.slice(1).map((to,i) => ({from:nodes[i],to,weight:1}))
};
const names = {queued:"排队中",running:"运行中",pausing:"正在暂停",paused:"已暂停",
    stepping:"单步执行中",resuming:"正在继续",completed:"已完成",interrupted:"已中断"};
let current, timer, busy=false;

function controls(active) {
    for (const key of ["pause","step","resume"]) {
        el(key).disabled = !active || !current?.controllable ||
            current.phase !== (key === "pause" ? "running" : "paused");
    }
}
async function request(id, suffix="", method="GET", data) {
    const reply=await fetch("/demo/v1/graph-tasks/"+id+suffix, {
        method, headers:{"X-Wex-Demo":"1","Content-Type":"application/json"},
        body:JSON.stringify(data),signal:AbortSignal.timeout(4000)
    });
    const value=await reply.json();
    if (!reply.ok) throw new Error(value.error || "请求失败");
    return value;
}
async function show(action) {
    if (busy) return;
    const id=action==="start" || action==="open" ? el("task").value : current.id;
    if (!/^[a-z0-9_-]{1,64}$/.test(id)) {
        el("error").textContent="请输入小写字母、数字、下划线或短横线";
        return;
    }
    clearTimeout(timer);
    busy=true;
    controls(false);
    el("start").disabled=el("open").disabled=true;
    if (action!=="poll") el("error").textContent="";
    let again=false;
    try {
        if (action==="start") current=await request(id,"","PUT",spec);
        else if (action==="open" || action==="poll") current=await request(id);
        else current=await request(id,"/control","POST",{action,revision:current.revision});
        try { localStorage.setItem("lastGraph",id); } catch { /* manual lookup remains available */ }
        const phase=current.phase || current.status;
        el("state").textContent=id+" · "+(names[phase] || phase);
        el("state").dataset.phase=phase;
        el("round").textContent=current.round ? current.round+" / "+current.total : "";
        el("progress").max=current.total || 100;
        el("progress").value=current.round || 0;
        el("signals").replaceChildren();
        again=current.status==="pending";
        if (phase==="completed") {
            const {result}=await request(id,"/result");
            el("progress").max=result.rounds;
            el("progress").value=result.rounds;
            el("round").textContent=result.rounds+" / "+result.rounds;
            for (const obs of result.observations) {
                const li=document.createElement("li");
                li.textContent=obs.cell+" · "+(obs.signal.flatMap((v,i)=>v?[i+1]:[]).join(", ") || "无");
                el("signals").append(li);
            }
        }
        el("error").textContent=current.error || "";
    } catch (e) {
        el("error").textContent=e.message;
        again=e.message==="refresh_graph_state";
        if (!again) {
            current=null;
            el("state").textContent="状态未确认，请重新查看";
            el("state").dataset.phase="unknown";
            el("signals").replaceChildren();
        }
    } finally {
        busy=false;
        controls(Boolean(current) && !el("error").textContent);
        el("start").disabled=el("open").disabled=false;
        if (again) timer=setTimeout(()=>show("poll"),250);
    }
}
for (const key of ["start","open","pause","step","resume"]) el(key).onclick=()=>show(key);
let last;
try { last=localStorage.getItem("lastGraph"); } catch { /* storage disabled */ }
if (last) { el("task").value=last; show("open"); }
