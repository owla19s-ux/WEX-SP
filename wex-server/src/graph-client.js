// Same-origin client for the fixed-pulse engine. No UI state, implicit retries or storage.
function check(ok, reason) {
    if (!ok) throw new Error(reason);
}

export function pulseSnapshot(input) {
    const {format, nodes, edges, source, route, amount, rounds, observers, ...extra} = input;
    const driven = format === "input-graph-v1";
    const v2 = driven || format === "fixed-pulse-v2";
    const drive = extra.input;
    if (driven) {
        check(drive && Object.keys(drive).length === 1 &&
            ((Number.isInteger(drive.periodic) && drive.periodic >= 1 && drive.periodic <= 1e6) ||
            (Number.isInteger(drive.random) && drive.random >= 0 && drive.random <= 4294967295)),
            "invalid_graph_input");
        delete extra.input;
    }
    const parameters = extra.parameters;
    if (v2) delete extra.parameters;
    check((v2 || format === "fixed-pulse-v1") && !Object.keys(extra).length, "unsupported_graph_format");
    check(Array.isArray(nodes) && nodes.length >= 1 && nodes.length <= 512, "invalid_nodes");
    const ids = new Set(nodes);
    check(ids.size === nodes.length && nodes.every(id => typeof id === "string" &&
        /^[A-Za-z0-9_-]{1,48}$/.test(id)), "invalid_node_id");
    check(ids.has(source) && ["copy", "split"].includes(route), "invalid_pulse_route");
    check(Number.isFinite(amount) && Math.abs(amount) <= 1e6, "invalid_pulse_amount");
    check(Number.isInteger(rounds) && rounds >= 1 && rounds <= 1000, "invalid_rounds");
    check(Array.isArray(observers) && observers.length >= 1 && observers.length <= 32 &&
        new Set(observers).size === observers.length && observers.every(id => ids.has(id)), "invalid_observers");
    check(Array.isArray(edges) && edges.length <= 2048, "invalid_edges");
    const seen = new Set();
    const links = edges.map(({from, to, weight, ...other}) => {
        const key = from + ":" + to;
        check(!Object.keys(other).length && ids.has(from) && ids.has(to) && !seen.has(key) &&
            Number.isFinite(weight) && Math.abs(weight) <= 100, "invalid_edge");
        seen.add(key);
        return {from, to, weight};
    });
    // Keep edge order: floating-point accumulation depends on it.
    const result = {format, nodes:[...nodes], source, amount, route, rounds, observers:[...observers], edges:links};
    if (v2) {
        check(parameters && Object.keys(parameters).length === 3, "invalid_parameters");
        const {gains, retain, threshold} = parameters;
        check(Array.isArray(gains) && gains.length === nodes.length &&
            [...gains].every(g => Number.isFinite(g) && Math.abs(g) <= 100), "invalid_gain");
        check(Number.isFinite(retain) && retain >= 0 && retain <= 1, "invalid_retain");
        check(Number.isFinite(threshold) && threshold >= 0 && threshold <= 1e9, "invalid_threshold");
        result.parameters = {gains:[...gains], retain, threshold};
    }
    if (driven) result.input={...drive};
    return result;
}

export function mechanismSnapshot(input) {
    const {format, inputs, ...options} = input;
    const receiver = format === "capacity-probe-v2";
    const positive = format === "clock-probe-v2";
    const capacity = receiver || format === "capacity-probe-v1";
    check(capacity || positive || format === "clock-probe-v1", "unsupported_mechanism");
    if (capacity) {
        check(Number.isFinite(options.capacity) && options.capacity >= 0 && options.capacity <= 1e9 &&
            Number.isInteger(options.depth) && options.depth >= 0 && options.depth <= 1000, "invalid_capacity");
    }
    if (receiver) {
        check(Number.isFinite(options.gain) && Math.abs(options.gain) <= 100 &&
            Number.isFinite(options.retain) && options.retain >= 0 && options.retain <= 1 &&
            Number.isFinite(options.threshold) && options.threshold >= 0 && options.threshold <= 1e9,
            "invalid_receiver");
    }
    check(Object.keys(options).length === (receiver ? 5 : capacity ? 2 : 0), "unsupported_mechanism_fields");
    check(Array.isArray(inputs) && inputs.length > 0 && inputs.length <= 1000, "invalid_rounds");
    const rows = Array.from(inputs, row => {
        check(Array.isArray(row) && row.length === (capacity ? 2 : 3) &&
            [...row].every(v => (capacity || positive) ? Number.isFinite(v) && Math.abs(v) <= 1e9 :
                Number.isInteger(v) && v >= -2147483648 && v <= 2147483647), "invalid_wave");
        return [...row];
    });
    return {format, ...options, inputs:rows};
}

async function request(id, suffix="", method="GET", data, collection="graph-tasks") {
    check(typeof id === "string" && /^[a-z0-9_-]{1,64}$/.test(id), "invalid_task_id");
    const reply = await fetch("/demo/v1/"+collection+"/"+id+suffix, {
        method, headers:{"X-Wex-Demo":"1","Content-Type":"application/json"},
        body:JSON.stringify(data), signal:AbortSignal.timeout(4000), mode:"same-origin", redirect:"error"
    });
    const value = await reply.json();
    if (!reply.ok) throw Object.assign(new Error(value.error || "graph_request_failed"), {status:reply.status});
    check(value.id === id, "unexpected_task_id");
    return value;
}

export const graphClient = Object.freeze({
    submitBatch: (id, base, cases) => request(id, "", "PUT", {base:pulseSnapshot(base), cases}, "graph-batches"),
    batchStatus: id => request(id, "", "GET", undefined, "graph-batches"),
    submit: (id, input) => request(id, "", "PUT", pulseSnapshot(input)),
    submitMechanism: (id, input) => request(id, "", "PUT", mechanismSnapshot(input)),
    status: id => request(id),
    result: id => request(id, "/result"),
    setGain(id, cell, gain, revision) {
        check(Number.isFinite(gain) && Math.abs(gain) <= 100, "invalid_gain");
        return request(id, "/gain", "POST", {cell, gain, revision});
    },
    recover(id, target) {
        check(target !== id && /^[a-z0-9_-]{1,64}$/.test(target), "invalid_recovery_id");
        return request(id, "/recover", "POST", {target});
    },
    control(id, action, revision) {
        check(["pause","step","resume"].includes(action), "unsupported_control");
        check(Number.isSafeInteger(revision) && revision >= 0, "invalid_revision");
        return request(id, "/control", "POST", {action, revision});
    }
});
