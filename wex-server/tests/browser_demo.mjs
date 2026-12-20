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
