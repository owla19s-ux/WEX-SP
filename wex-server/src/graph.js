import {graphClient} from "./graph-client.js";
const el = id => document.getElementById(id);
const nodes = Array.from({length:100}, (_, i) => "b" + (1+Math.floor(i/20)) + "c" + (1+i%20));
const spec = {
    format:"fixed-pulse-v2", parameters:{gains:nodes.map(()=>1),retain:0,threshold:0}, nodes, source:nodes[0], amount:1, route:"copy", rounds:100,
    observers:nodes.filter((_, i) => i%20 === 19),
    edges:nodes.slice(1).map((to,i) => ({from:nodes[i],to,weight:1}))
};
const probes = {
    receiver: {format:"capacity-probe-v2", capacity:5, depth:1, gain:2, retain:0, threshold:8,
        inputs:Array.from({length:100}, (_,i)=>i%4===0 ? [10,0] : [0,0])},
    positive: {format:"clock-probe-v2",
        inputs:Array.from({length:100}, (_,i)=>[i+1, [2,3,0,0.5,-1][i%5], i%6<3 ? 0.5 : 0])},
    capacity: {format:"capacity-probe-v1", capacity:1, depth:2,
        inputs:Array.from({length:100}, (_,i)=>[[3,-1],[2,-2],[7,-3]][i%10] || [0,0])},
    clock: {format:"clock-probe-v1",
        inputs:Array.from({length:100}, (_,i)=>[i+1, Number(i%4<2), Number(i%6<3)])}
};
const labels = {actual:"实际接收", pending:"待处理", dropped:"丢弃", batches:"排队批次",
    served:"处理量", clipped:"限幅标记", rising:"上升沿", output:"输出"};
function showChannels(entries) {
    el("signals").replaceChildren(...entries.map(([key,value])=>{
        const [kind,line]=key.split("_");
        const li=document.createElement("li");
        li.dataset.channel=key;
        li.textContent=(labels[kind] || kind)+(line ? " "+line : "")+" · "+value;
        return li;
    }));
}
function clearSignals() {
    el("signals").replaceChildren();
    el("signalTitle").textContent="各板末格收到脉冲的轮次";
    el("replay").hidden=true;
    el("frame").oninput=null;
}
function replay(result) {
    const slider=el("frame");
    slider.max=result.rounds;
    slider.value=result.rounds;
    slider.oninput=()=>{
        el("frameNumber").textContent=slider.value+" / "+result.rounds;
        showChannels(result.observations.map(o=>[o.cell,o.signal[slider.valueAsNumber-1]]));
    };
    el("signalTitle").textContent="逐轮观察";
    el("replay").hidden=false;
    slider.oninput();
}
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
        if (action==="start") {
            const probe=probes[el("plan").value];
            const drive={periodic:{periodic:10},random:{random:11}}[el("plan").value];
            const graph=drive ? {...spec,format:"input-graph-v1",input:drive} : spec;
            current=probe ? await graphClient.submitMechanism(id,probe) : await graphClient.submit(id,graph);
        }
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
        clearSignals();
        if (current.checkpoint_signals) {
            el("signalTitle").textContent="检查点观察 · 第 "+current.checkpoint_round+" 轮";
            showChannels(Object.entries(current.checkpoint_signals));
        }
        again=current.status==="pending";
        if (phase==="completed") {
            const {format,result}=await graphClient.result(id);
            el("progress").max=result.rounds;
            el("progress").value=result.rounds;
            el("round").textContent=result.rounds+" / "+result.rounds;
            if (format==="mechanism-http-result-v1" || format==="input-graph-http-result-v1") replay(result);
            else for (const obs of result.observations) {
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
            clearSignals();
        } else if (action==="recover" || action==="apply") {
            if (current) controls(true);
        } else if (!again) {
            current=null;
            el("state").textContent="状态未确认，请重新查看";
            el("state").dataset.phase="unknown";
            clearSignals();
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

let batchTimer;
async function showBatch(submit) {
    clearTimeout(batchTimer);
    const id=el("batchId").value;
    el("batchStart").disabled=el("batchOpen").disabled=true;
    el("batchId").readOnly=true;
    el("seeds").readOnly=true;
    try {
        if (!/^[a-z0-9_-]{1,61}$/.test(id)) throw new Error("批次编号无效");
        let batch;
        if (submit) {
            const parts=el("seeds").value.split(/[,，]/).map(s=>s.trim());
            if (parts.length>64 || parts.some(s=>!/^\d+$/.test(s) || Number(s)>4294967295)) {
                throw new Error("请输入 1 到 64 个以逗号分隔的无符号 32 位整数");
            }
            const base={...spec,format:"input-graph-v1",input:{random:0}};
            batch=await graphClient.submitBatch(id,base,parts.map(seed=>({seed:Number(seed)})));
        } else {
            batch=await graphClient.batchStatus(id);
        }
        const completed=batch.cases.filter(c=>c.status==="completed").length;
        el("batchState").textContent=id+" · "+(batch.finished?"已结束":"处理中")+" · 成功 "+completed+" / "+batch.cases.length;
        el("cases").replaceChildren(...batch.cases.map(c=>{
            const li=document.createElement("li");
            const button=document.createElement("button");
            button.textContent=c.id+" · "+(names[c.status] || c.status);
            button.disabled=c.status==="queued";
            button.onclick=()=>{
                if (busy) return;
                el("task").value=c.id;
                show("open");
            };
            li.append(button);
            return li;
        }));
        if (!batch.finished) batchTimer=setTimeout(()=>showBatch(false),1000);
    } catch (e) {
        el("cases").replaceChildren();
        el("batchState").textContent=id+" · "+e.message;
    } finally {
        el("batchStart").disabled=el("batchOpen").disabled=false;
        el("batchId").readOnly=el("seeds").readOnly=false;
    }
}
el("batchId").oninput=()=>{
    clearTimeout(batchTimer);
    el("cases").replaceChildren();
    el("batchState").textContent="";
};
el("batchStart").onclick=()=>showBatch(true);
el("batchOpen").onclick=()=>showBatch(false);
