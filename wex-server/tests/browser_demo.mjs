import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, mkdir, readFile, readdir, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { once } from "node:events";

const [binary, chrome = "google-chrome"] = process.argv.slice(2);
if (!binary || typeof WebSocket !== "function") throw new Error("service binary and Node with native WebSocket required");

const root = await mkdtemp(join(tmpdir(), "wex-browser-"));
const children = [];
let ws;
const pause = (ms) => new Promise(resolve => setTimeout(resolve, ms));
async function retry(fn, label) {
    for (let i = 0; i < 150; i++) {
        try { const value = await fn(); if (value) return value; } catch {}
        await pause(100);
    }
    throw new Error("timed out: " + label);
}

function start(program, args, options) {
    const child = spawn(program, args, options);
    children.push(child);
    child.on("error", error => console.error(program, error.message));
    return child;
}

try {
    const store = join(root, "store");
    const profile = join(root, "browser");
    const vault = join(root, "vault");
    await mkdir(vault, { mode: 0o700 });
    await mkdir(store, { mode: 0o700 });
    const service = start(binary, [store, "serve", "0", vault], { stdio: ["ignore", "pipe", "inherit"] });
    let listen;
    createInterface({ input: service.stdout }).on("line", line => {
        listen ||= /^listening (http:\/\/127\.0\.0\.1:\d+)$/.exec(line)?.[1];
    });
    const base = await retry(() => listen, "loopback service did not start");
    start(chrome, [
        "--headless", "--disable-dev-shm-usage", "--no-first-run", "--disable-background-networking",
        "--remote-debugging-address=127.0.0.1", "--remote-debugging-port=0",
        "--user-data-dir=" + profile, "about:blank",
    ], { stdio: ["ignore", "ignore", "inherit"] });
    const port = await retry(async () => {
        const data = await readFile(join(profile, "DevToolsActivePort"), "utf8");
        return /^\d+/.exec(data)?.[0];
    }, "Chrome DevTools");
    const target = await retry(async () => {
        const pages = await (await fetch("http://127.0.0.1:" + port + "/json/list", { signal: AbortSignal.timeout(500) })).json();
        return pages.find(page => page.type === "page")?.webSocketDebuggerUrl;
    }, "Chrome page");
    ws = new WebSocket(target);
    await Promise.race([once(ws, "open"), pause(5000).then(() => { throw new Error("CDP socket did not open"); })]);
    let id = 0;
    const pending = new Map();
    ws.addEventListener("message", event => {
        const first = JSON.parse(event.data);
        if (!pending.has(first.id)) return;
        const finish = pending.get(first.id);
        pending.delete(first.id);
        finish(first);
    });
    async function cdp(method, params = {}) {
        const key = ++id;
        const r = await new Promise((resolve, reject) => {
            const timer = setTimeout(() => { pending.delete(key); reject(new Error("CDP timeout: " + method)); }, 5000);
            pending.set(key, result => { clearTimeout(timer); resolve(result); });
            ws.send(JSON.stringify({id: key, method, params}));
        });
        if (r.error) throw new Error(method + ": " + r.error.message);
        return r.result;
    }
    async function evalPage(expression) {
        const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
        if (r.exceptionDetails) throw new Error("browser script failed: " + r.exceptionDetails.text);
        return r.result.value;
    }
    async function status(expected, marker = "") {
        return retry(() => evalPage(`
            Boolean(document.querySelector("#message")?.dataset.taskId === "browser-case"
                && document.querySelector("#message").dataset.taskStatus === "${expected}" ${marker})
        `), "browser task status " + expected);
    }
    await cdp("Page.navigate", { url: base + "/demo" });
    await retry(() => evalPage('Boolean(document.querySelector("#submit") && document.readyState === "complete")'), "demo page rendering");
    console.log("Actual browser:", (await cdp("Browser.getVersion")).product);
    assert.equal(await evalPage(`(async()=> (await fetch("/v1/tasks/browser-case")).status)()`), 403);
    assert.equal(await evalPage(`(async()=> (await fetch("/demo/v1/tasks/browser-case")).status)()`), 403);
    console.log("Browser/API guard checks passed");
    await evalPage('document.querySelector("#task").value = "browser-case"; document.querySelector("#seed").value = "11"; document.querySelector("#submit").click()');
    await status("pending");
    assert.equal(await evalPage('new URL(location.href).searchParams.get("task")'), "browser-case");
    console.log("Browser submitted browser-case and received pending");
    await evalPage("window.__previousDocument = true");
    await cdp("Page.reload");
    await status("pending", "&& !window.__previousDocument && performance.getEntriesByType('navigation')[0]?.type === 'reload'");
    assert.equal(await evalPage('document.querySelector("#task").value'), "browser-case");
    console.log("Browser reloaded the document and found the same pending task");
    await evalPage('document.querySelector("#run").click()');
    await status("completed");
    const previous = await evalPage('JSON.parse(document.querySelector("#result").textContent)');
    assert.equal(previous.round, 6);
    assert.equal(previous.output, 0.07504692277871072);
    await evalPage("window.__previousDocument = true");
    await cdp("Page.reload");
    await status("completed", "&& !window.__previousDocument && performance.getEntriesByType('navigation')[0]?.type === 'reload'");
    assert.deepEqual(await evalPage('JSON.parse(document.querySelector("#result").textContent)'), previous);
    console.log("Browser reloaded completed browser-case and retrieved the same round-6 result");

    assert.equal(await evalPage('document.querySelector("#archive-panel").hidden'), false);
    assert.equal(await evalPage('document.querySelector("#archive").disabled'), false);
    assert.deepEqual((await readdir(vault)).sort(), [".vault.lock"]); // finished is not auto-archived
    const runtimeFile = join(store, "task-browser-case.txt");
    const runtimeBefore = await readFile(runtimeFile, "utf8");
    const blocker = join(vault, ".archive-write.tmp");
    await mkdir(blocker);
    await evalPage('document.querySelector("#project").value = "proof"; document.querySelector("#archive").click()');
    await retry(() => evalPage('document.querySelector("#archive-status").textContent.startsWith("归档失败")'), "archive failure");
    assert.equal(await evalPage('document.querySelector("#message").dataset.taskStatus'), "completed");
    assert.deepEqual(await evalPage('JSON.parse(document.querySelector("#result").textContent)'), previous);
    assert.equal(await evalPage('document.querySelector("#archive-status").dataset.archiveId ?? null'), null);
    assert.equal(await readFile(runtimeFile, "utf8"), runtimeBefore);
    console.log("Browser archive failure left the completed run and result unchanged");

    await rm(blocker, { recursive: true });
    await evalPage('document.querySelector("#archive").click()');
    const archiveSeen = () => evalPage('document.querySelector("#archive-status").dataset.archiveId === "5-proof-browser-case"');
    await retry(archiveSeen, "successful manual archive");
    const reportFile = join(vault, "5-proof-browser-case.json");
    const before = await readFile(reportFile, "utf8");
    const report = JSON.parse(before);
    assert.equal(report.project, "proof");
    assert.equal(report.task_id, "browser-case");
    assert.equal(report.input.seed, 11);
    assert.equal(report.result.round, previous.round);
    assert.equal(report.result.output, String(previous.output));
    const archiveMtime = (await stat(reportFile, { bigint: true })).mtimeNs;
    await evalPage('document.querySelector("#archive").click()');
    await retry(archiveSeen, "duplicate returned same archive ID");
    assert.equal(await readFile(reportFile, "utf8"), before);
    assert.equal((await stat(reportFile, { bigint: true })).mtimeNs, archiveMtime);
    assert.deepEqual((await readdir(vault)).sort(), [".vault.lock", "5-proof-browser-case.json"]);
    assert.equal(await readFile(runtimeFile, "utf8"), runtimeBefore);
    console.log("Browser archived on retry; duplicate returned same archive ID and did not rewrite result");

    // The usual startup has no vault route and shows no archive controls.
    const plain = join(root, "plain-store");
    await mkdir(plain, { mode: 0o700 });
    const without = start(binary, [plain, "serve", "0"], { stdio: ["ignore", "pipe", "inherit"] });
    let plainOrigin;
    createInterface({ input: without.stdout }).on("line", line => {
        plainOrigin ||= /^listening (http:\/\/127\.0\.0\.1:\d+)$/.exec(line)?.[1];
    });
    const plainBase = await retry(() => plainOrigin, "no-vault server");
    const check = await cdp("Page.navigate", { url: plainBase + "/demo" });
    assert.equal(check.errorText ?? "", "");
    await retry(() => evalPage(`location.origin === "${plainBase}" && document.readyState === "complete" && document.querySelector("#archive-panel")?.hidden === true`), "no-vault archive panel hidden");
    assert.equal(await evalPage(`(async()=> (await fetch("/demo/v1/tasks/browser-case/archive", { method:"POST", headers: {"X-Wex-Demo":"1", "Content-Type":"application/json"}, body:'{"project":"proof"}' })).status)()`), 404);
    console.log("Default startup has no archive route or visible archive panel");

    // This directory has no management service when the browser submits.
    const graphs = join(root, "graph-store");
    await mkdir(graphs, {mode:0o700});
    let engineProcess;
    async function launchGraph(args) {
        const proc=start(binary,[graphs,...args],{stdio:["ignore","pipe","inherit"]});
        if (args[0]==="graph-web") engineProcess=proc;
        let url;
        createInterface({input:proc.stdout}).on("line",line=>{
            url ||= /^listening (http:\/\/127\.0\.0\.1:\d+)$/.exec(line)?.[1];
        });
        return retry(()=>url,"graph endpoint");
    }
    const direct = await launchGraph(["graph-web","60"]);
    const page = direct + "/demo/graph";
    const phase = name=>retry(()=>evalPage('document.querySelector("#state")?.dataset.phase === '+JSON.stringify(name)),name);
    const click = key=>retry(()=>evalPage(`(()=>{
        const button=document.getElementById("${key}");
        if(!button || button.disabled) return false;
        button.click();
        return true;
    })()`),"click "+key);
    const round = ()=>evalPage('document.querySelector("progress").value');
    await cdp("Page.navigate",{url:page});
    await retry(()=>evalPage('Boolean(document.querySelector("#start") && document.readyState==="complete")'),"graph page");
    // A second UI can use the module without the demo's DOM or local storage.
    const checked = await evalPage(`(async()=>{
        const {pulseSnapshot,graphClient}=await import("/demo/graph-client.js");
        const input={format:"fixed-pulse-v1",nodes:["a","b"],source:"a",route:"split",
            amount:0.25,rounds:3,observers:["b"],edges:[{from:"a",to:"b",weight:2}]};
        const snapshot=pulseSnapshot(input);
        input.edges[0].weight=3;
        const errors=[];
        for(const bad of [{retain:1},{rounds:1001},{nodes:["a","a"]},{observers:["missing"]},
                {edges:[{...input.edges[0],delay:2}]},{edges:[...input.edges,...input.edges]}]){
            try{await graphClient.submit("unsupported",{...input,...bad});}
            catch(e){errors.push(e.message);}
        }
        await graphClient.submit("module-case",snapshot);
        return errors;
    })()`);
    assert.deepEqual(checked,["unsupported_graph_format","invalid_rounds","invalid_node_id",
        "invalid_observers","invalid_edge","invalid_edge"]);
    await retry(()=>evalPage(`(async()=>{
        const {graphClient}=await import("/demo/graph-client.js");
        return (await graphClient.status("module-case")).status==="completed";
    })()`),"module task");
    assert.deepEqual(await evalPage(`(async()=>{
        const {graphClient}=await import("/demo/graph-client.js");
        return (await graphClient.result("module-case")).result.observations[0].signal;
    })()`),[0,0.5,0]);
    assert.ok(!(await readdir(graphs)).includes("graph-v1-unsupported.json"));
    console.log("Independent browser client: snapshot isolation and unsupported inputs passed");
    // Independent Node reference, using exact binary fractions and incoming links.
    function reference(input) {
        const {nodes, edges, observers, rounds, parameters:p} = input;
        const observations = observers.map(cell=>({cell,signal:[]}));
        let clipped_values = 0;
        let seed = input.input?.random;
        let last = new Map(nodes.map(id=>[id,0]));
        for (let r=0; r<rounds; r++) {
            let drive = r===0 ? input.amount : 0;
            if (input.input?.periodic) drive = r%input.input.periodic===0 ? input.amount : 0;
            if (seed!==undefined) {
                seed = (Math.imul(seed,1664525)+1013904223)>>>0;
                drive = input.amount*(seed/4294967296);
            }
            const next = new Map();
            for (const [i,id] of nodes.entries()) {
                let incoming = id===input.source ? drive : 0;
                for (const edge of edges.filter(e=>e.to===id)) {
                    const n = input.route==="copy" ? 1 : edges.filter(e=>e.from===edge.from).length;
                    incoming += last.get(edge.from)/n*edge.weight;
                }
                let value = p ? incoming*p.gains[i]+last.get(id)*p.retain : incoming;
                if (Math.abs(value)>1e9) {
                    clipped_values++;
                    value = Math.sign(value)*1e9;
                }
                next.set(id, Math.abs(value)<(p?.threshold ?? 0) ? 0 : value || 0);
            }
            for (const obs of observations) obs.signal.push(next.get(obs.cell));
            last = next;
        }
        return {rounds,clipped_values,observations};
    }
    for (const version of [1,2,3,4]) for (const route of ["copy","split"]) {
        const id = "ref-"+version+"-"+route;
        const input = {format:"fixed-pulse-v"+version,route,nodes:["s","a","b","c"],
            source:"s",amount:1,rounds:18,observers:["c","b","s","a"],
            edges:[["s","a",1],["s","b",-0.5],["a","c",2],["b","c",1],["c","s",100]]
                .map(([from,to,weight])=>({from,to,weight}))};
        if (version>2) {
            input.format="input-graph-v1";
            input.input=version===3 ? {periodic:3} : {random:11};
        }
        if (version>=2) input.parameters={gains:[1,0.5,-1,2],retain:0.5,threshold:0.25};
        const expected = reference(input);
        const call = method=>evalPage(`(async()=>{
            const {graphClient}=await import("/demo/graph-client.js");
            return graphClient.${method}("${id}",${JSON.stringify(input)});
        })()`);
        await call("submit");
        await retry(async()=> (await call("status")).status==="completed",id);
        assert.deepEqual((await call("result")).result,expected,id);
    }
    console.log("Node round parity through browser: V1/V2, periodic, seeded random, copy, split, feedback and retention");
    await click("start");
    await phase("running");
    assert.ok(!(await readdir(graphs)).includes(".store.lock"));
    const beforeRound = await round();
    await cdp("Page.navigate",{url:"about:blank"});
    await retry(()=>evalPage('location.href==="about:blank"'),"leave graph page");
    await pause(350);
    await cdp("Page.navigate",{url:page});
    await phase("running");
    assert.ok(await round()>beforeRound);
    await click("pause");
    await phase("paused");
    async function checkTaskSwitch(keys) {
        assert.equal(await evalPage(`(()=>{
            const field=document.querySelector("#task");
            const old=field.value;
            const disabled=()=>${JSON.stringify(keys)}.every(k=>document.getElementById(k).disabled);
            const change=value=>{
                field.value=value;
                field.dispatchEvent(new Event("input",{bubbles:true}));
            };
            const enabled=()=>${JSON.stringify(keys)}.every(k=>!document.getElementById(k).disabled);
            const initial=enabled();
            change("different-task");
            const guarded=disabled();
            change(old);
            return initial && guarded && enabled();
        })()`),true);
    }
    await checkTaskSwitch(["apply","step","resume"]);
    const paused = await round();
    await pause(200);
    assert.equal(await round(),paused);
    const manager = await launchGraph(["serve-engine","0"]);
    const task = "/demo/v1/graph-tasks/pulse-1";
    const headers = {Origin:manager,"Sec-Fetch-Site":"same-origin","X-Wex-Demo":"1","Content-Type":"application/json"};
    const info = await (await fetch(manager+task,{headers})).json();
    assert.equal(info.round,paused);
    const control = action=>fetch(manager+task+"/control",{method:"POST",headers,body:JSON.stringify({action,revision:info.revision})});
    assert.equal((await control("edit")).status,400);
    await click("apply");
    await retry(()=>evalPage('document.querySelectorAll("#changes li").length===1'), "gain recorded");
    assert.equal((await control("resume")).status,409);
    await click("step");
    await retry(()=>evalPage('document.querySelector("#state").dataset.phase==="paused" && document.querySelector("progress").value==='+ (paused+1)), "single step");
    assert.equal((await control("resume")).status,409);
    assert.equal(await round(),paused+1);
    await click("resume");
    await phase("completed");
    await retry(()=>evalPage('document.querySelectorAll("#signals li").length===5'),"graph report");
    assert.deepEqual(await evalPage('Array.from(document.querySelectorAll("#signals li"),li=>li.textContent.split(" · ")[1])'),["20","40","60","80","100"]);
    assert.equal((await (await fetch(manager+task+"/result",{headers})).json()).result.rounds,100);
    const edited = await (await fetch(manager+task+"/result",{headers})).json();
    assert.equal(edited.result.observations[4].signal[99],2);
    assert.equal(edited.edits[0].after_round,paused);
    assert.equal(edited.edits[0].source,"engine-page");
    console.log("Direct engine page, reconnect, pause, one step, stale management revision and completion passed");

    await evalPage('document.querySelector("#task").value="before-loss"');
    await click("start");
    await phase("running");
    await click("pause");
    await phase("paused");
    const savedRound = await round();
    await click("apply");
    await retry(()=>evalPage('document.querySelectorAll("#changes li").length===1'),"edit before loss");
    await cdp("Page.navigate",{url:"about:blank"});
    const exited = once(engineProcess,"exit");
    engineProcess.kill("SIGKILL");
    await exited;
    const restarted = await launchGraph(["graph-web","10"]);
    await cdp("Page.navigate",{url:restarted+"/demo/graph"});
    await retry(()=>evalPage('document.readyState==="complete" && !!document.querySelector("#open")'), "restarted page");
    await evalPage('document.querySelector("#task").value="before-loss"');
    await click("open");
    await phase("interrupted");
    await checkTaskSwitch(["recover"]);
    assert.equal(await evalPage('document.querySelector("#checkpoint").textContent'),"已保存至第 "+savedRound+" 轮");
    await evalPage('document.querySelector("#target").value="after-loss"');
    // Lose the first status response after a real accepted POST.
    await evalPage(`(()=>{
        const original=window.fetch;
        window.fetch=async (...args)=>{
            const reply=await original(...args);
            if (String(args[0]).endsWith("/after-loss")) {
                window.fetch=original;
                throw new TypeError("lost status response");
            }
            return reply;
        };
        return true;
    })()`);
    await click("recover");
    await phase("unknown");
    assert.equal(await evalPage('localStorage.getItem("lastGraph")'),"after-loss");
    assert.equal(await evalPage('document.querySelector("#recover").disabled'),true);
    assert.equal(await evalPage('document.querySelector("#checkpoint").textContent'),"");
    await cdp("Page.reload");
    await retry(()=>evalPage('document.querySelector("#task")?.value==="after-loss" && document.querySelector("#state").dataset.phase!=="unknown"'),"reopen accepted target");
    await phase("completed");
    const query = id=>fetch(manager+"/demo/v1/graph-tasks/"+id,{headers}).then(r=>r.json());
    assert.equal((await query("before-loss")).status,"interrupted");
    const restored = await query("after-loss/result");
    assert.equal(restored.edits.length,1);
    assert.deepEqual(restored.result,edited.result);
    console.log("Browser explicit recovery preserved one paused edit and its source");
    for (const [kind, channel, value] of [
        ["capacity","actual_2",-0.25], ["clock","rising_1",1],
        ["receiver","output",10], ["positive","rising_1",1]
    ]) {
        const id="probe-"+kind;
        await evalPage(`document.getElementById("task").value="${id}";
            document.getElementById("plan").value="${kind}"`);
        await click("start");
        await phase("running");
        await click("pause");
        await phase("paused");
        const at=await round();
        assert.equal(await evalPage('document.getElementById("apply").disabled'),true);
        assert.ok((await query(id)).checkpoint_signals);
        await cdp("Page.reload");
        await retry(()=>evalPage(`document.getElementById("task")?.value==="${id}" &&
            document.getElementById("state").dataset.phase==="paused" &&
            !!document.querySelector('[data-channel="${channel}"]')`),"reopen paused probe");
        assert.equal(await round(),at);
        await click("step");
        await retry(()=>evalPage(`document.getElementById("state").dataset.phase==="paused" &&
            document.getElementById("progress").value===${at+1}`),"probe step");
        await click("resume");
        await phase("completed");
        await retry(()=>evalPage('!document.getElementById("replay").hidden'),"probe replay");
        const before=await query(id+"/result");
        assert.equal(before.format,"mechanism-http-result-v1");
        const trace = name=>before.result.observations.find(o=>o.cell===name).signal;
        if (kind==="receiver") {
            assert.deepEqual(trace("output").slice(0,5),[0,10,10,0,0]);
            assert.deepEqual(trace("pending_1").slice(0,5),[0,5,0,0,0]);
        }
        if (kind==="positive") {
            assert.deepEqual(trace("rising_1").slice(0,6),[0,1,0,0,1,0]);
            assert.deepEqual(trace("output_1").slice(0,6),[0,1,1,1,4,4]);
        }
        assert.equal(await evalPage(`(()=>{
            const frame=document.getElementById("frame");
            frame.value=2;
            frame.dispatchEvent(new Event("input"));
            return Number(document.querySelector('[data-channel="${channel}"]').textContent.split(" · ")[1]);
        })()`),value);
        assert.deepEqual(await query(id+"/result"),before);
        console.log("PASS browser checkpoint reconnect, step and read-only replay",kind);
    }
    const batchUrl=manager+"/demo/v1/graph-batches/scan";
    const getBatch=async()=> (await fetch(batchUrl,{headers})).json();
    assert.equal((await fetch(batchUrl)).status,403);
    assert.equal((await fetch(batchUrl,{headers})).status,404);
    await evalPage('document.getElementById("seeds").value="11,42,11"');
    await click("batchStart");
    await retry(async()=> (await getBatch()).cases?.length===3,"manager sees browser batch");
    await cdp("Page.reload");
    await retry(()=>evalPage('document.readyState==="complete" && !!document.getElementById("batchOpen")'),"reload batch");
    await click("batchOpen");
    await retry(()=>evalPage('document.querySelectorAll("#cases button").length===3 && document.getElementById("batchState").textContent.includes("成功 3 / 3")'),"batch complete");
    const completedBatch=await getBatch();
    assert.equal(completedBatch.finished,true);
    const results=await Promise.all(completedBatch.cases.map(c=>query(c.id+"/result")));
    assert.deepEqual(results[0].result,results[2].result);
    assert.notDeepEqual(results[0].result,results[1].result);
    await evalPage('document.querySelector("#cases button").click()');
    await retry(()=>evalPage('document.getElementById("state").textContent.includes("scan-01") && !document.getElementById("replay").hidden'),"batch case replay");
    console.log("PASS batch browser submit, manager lookup, reload, seed parity and case replay");
} finally {
    ws?.close();
    for (const child of children.reverse()) {
        if (child.pid && child.exitCode === null && child.signalCode === null) {
            const exit = once(child, "exit");
            child.kill();
            await Promise.race([exit, pause(2000)]);
        }
    }
    await rm(root, { recursive: true, force: true, maxRetries: 3 });
}
