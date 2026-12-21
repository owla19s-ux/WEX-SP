import {graphClient} from "./graph-client.js";
const el = id => document.getElementById(id);
const nodes = Array.from({length:100}, (_, i) => "b" + (1+Math.floor(i/20)) + "c" + (1+i%20));
const spec = {
    format:"fixed-pulse-v2", parameters:{gains:nodes.map(()=>1),retain:0,threshold:0}, nodes, source:nodes[0], amount:1, route:"copy", rounds:100,
    observers:nodes.filter((_, i) => i%20 === 19),
    edges:nodes.slice(1).map((to,i) => ({from:nodes[i],to,weight:1}))
};
const names = {queued:"排队中",running:"运行中",pausing:"正在暂停",paused:"已暂停",
    stepping:"单步执行中",resuming:"正在继续",completed:"已完成",interrupted:"已中断"};
let current, timer, busy=false;

function controls(active) {
    active = active && current?.id === el("task").value;
    el("apply").disabled=!active || !current?.gain_enabled || !current?.controllable;
    el("recover").disabled=!active || el("recovery").hidden;
    for (const key of ["pause","step","resume"]) {
        el(key).disabled = !active || !current?.controllable ||
            current.phase !== (key === "pause" ? "running" : "paused");
    }
}
async function show(action) {
    if (busy) return;
    if (!["start","open","poll"].includes(action) && current?.id !== el("task").value) return;
    let id=action==="start" || action==="open" ? el("task").value : current.id;
    if (!/^[a-z0-9_-]{1,64}$/.test(id)) {
        el("error").textContent="请输入小写字母、数字、下划线或短横线";
        return;
    }
    clearTimeout(timer);
    busy=true;
    el("task").readOnly=action!=="poll";
    controls(false);
    el("start").disabled=el("open").disabled=true;
    if (action!=="poll") el("error").textContent="";
    let again=false;
    const target=el("target").value;
    let accepted=false;
    try {
        if (action==="start") current=await graphClient.submit(id,spec);
        else if (action==="open" || action==="poll") current=await graphClient.status(id);
        else if (action==="apply") {
            current=await graphClient.setGain(id,el("cell").value,el("gain").valueAsNumber,current.revision);
        } else if (action==="recover") {
            const receipt=await graphClient.recover(id,target);
            if (receipt.target!==target) throw new Error("unexpected_recovery_target");
            accepted=true;
            try { localStorage.setItem("lastGraph",target); } catch { /* manual lookup */ }
            id=receipt.target;
            el("task").value=id;
            current=await graphClient.status(id);
        }
        else current=await graphClient.control(id,action,current.revision);
        try { localStorage.setItem("lastGraph",id); } catch { /* manual lookup remains available */ }
        const phase=current.phase || current.status;
        el("state").textContent=id+" · "+(names[phase] || phase);
        el("state").dataset.phase=phase;
        el("round").textContent=current.round ? current.round+" / "+current.total : "";
        el("progress").max=current.total || 100;
        el("progress").value=current.round || 0;
        el("checkpoint").textContent=current.checkpoint_round ? "已保存至第 "+current.checkpoint_round+" 轮" : "";
        el("recovery").hidden=!(current.error==="graph_interrupted" && current.checkpoint_round);
        el("changes").replaceChildren(...(current.edits || []).map(edit=>{
            const li=document.createElement("li");
            li.textContent=edit.cell+" · 第 "+(edit.after_round+1)+" 轮起 · "+edit.before+" → "+edit.gain+" · "+edit.source;
            return li;
        }));
        el("signals").replaceChildren();
        again=current.status==="pending";
        if (phase==="completed") {
            const {result}=await graphClient.result(id);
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
        if (action==="recover" && (accepted || (!e.status && e.message!=="invalid_recovery_id") || e.status>=500)) {
            current=null;
            again=false;
            el("state").dataset.phase="unknown";
            el("state").textContent=accepted ? "续算已受理，状态待确认" : "续算请求结果未确认";
            el("error").textContent="请先查看任务 "+target+"，核对来源后再操作";
            el("recovery").hidden=true;
            el("checkpoint").textContent=el("round").textContent="";
            el("progress").value=0;
            el("changes").replaceChildren();
            el("signals").replaceChildren();
        } else if (action==="recover" || action==="apply") {
            if (current) controls(true);
        } else if (!again) {
            current=null;
            el("state").textContent="状态未确认，请重新查看";
            el("state").dataset.phase="unknown";
            el("signals").replaceChildren();
        }
    } finally {
        busy=false;
        el("task").readOnly=false;
        controls(Boolean(current));
        el("start").disabled=el("open").disabled=false;
        if (again) timer=setTimeout(()=>show("poll"),250);
    }
}
for (const key of ["start","open","pause","step","resume","apply","recover"]) el(key).onclick=()=>show(key);
el("task").oninput=()=>controls(!busy && Boolean(current));
let last;
try { last=localStorage.getItem("lastGraph"); } catch { /* storage disabled */ }
if (last) { el("task").value=last; show("open"); }
