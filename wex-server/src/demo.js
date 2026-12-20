"use strict";
const task = document.querySelector("#task");
const seed = document.querySelector("#seed");
const message = document.querySelector("#message");
const result = document.querySelector("#result");
const buttons = [...document.querySelectorAll("button")];
const statuses = { pending: "待执行", interrupted: "已中断", completed: "已完成" };
const validId = id => /^[a-z0-9_-]{1,64}$/.test(id);

async function api(path, method = "GET", body) {
    const headers = { "X-Wex-Demo": "1" };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const response = await fetch(path, { method, headers, body });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) {
        const detail = data.error === "task_conflict" ? "同一编号已有不同种子"
            : data.error === "unknown_task" ? "没有该任务"
            : data.error === "storage_error_check_task_status" ? "写入未确认，请用同一编号查找"
            : "操作失败";
        throw new Error(detail + "（" + response.status + "）");
    }
    return data;
}

async function operate(kind) {
    if (buttons.some(button => button.disabled)) return;
    const id = task.value.trim();
    if (!validId(id)) {
        message.textContent = "任务编号只能使用小写字母、数字、短横线和下划线。";
        return;
    }
    const value = seed.valueAsNumber;
    if (kind === "submit" && (!Number.isInteger(value) || value < 0 || value > 4294967295)) {
        message.textContent = "种子必须是 0 至 4294967295 的整数。";
        return;
    }
    const path = "/demo/v1/tasks/" + encodeURIComponent(id);
    for (const button of buttons) button.disabled = true;
    result.textContent = "";
    delete message.dataset.taskId;
    delete message.dataset.taskStatus;
    message.textContent = "连接本机任务服务…";
    try {
        const data = kind === "submit" ? await api(path, "PUT", JSON.stringify({ seed: value }))
            : kind === "run" ? await api(path + "/run", "POST")
            : await api(path);
        const url = new URL(location.href);
        url.searchParams.set("task", data.id);
        history.replaceState(null, "", url);
        seed.value = String(data.seed);
        if (data.status === "completed") {
            const completed = await api(path + "/result");
            result.textContent = JSON.stringify(completed.result, null, 2);
        }
        message.textContent = data.id + "：" + (statuses[data.status] || data.status);
        message.dataset.taskId = data.id;
        message.dataset.taskStatus = data.status;
    } catch (error) {
        message.textContent = error.message;
    } finally {
        for (const button of buttons) button.disabled = false;
    }
}

document.querySelector("#submit").addEventListener("click", () => operate("submit"));
document.querySelector("#lookup").addEventListener("click", () => operate("lookup"));
document.querySelector("#run").addEventListener("click", () => operate("run"));
const selected = new URL(location.href).searchParams.get("task");
if (selected !== null && validId(selected)) {
    task.value = selected;
    operate("lookup");
}
