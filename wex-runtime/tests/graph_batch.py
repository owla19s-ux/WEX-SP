"""Linux process tests for durable sequential batches. No network required."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

binary = sys.argv[1]
params = dict(gains=[1], retain=0, threshold=0)
base = dict(format="input-graph-v1", input={"random":11}, nodes=["a"], edges=[],
            observers=["a"], source="a", route="copy", rounds=40, amount=1,
            parameters=params)
plan = dict(base=base, cases=[{}, {"seed":42}, {"amount":2}, {"parameters":dict(params, gains=[-1])}])


def call(*args, body=None, fail=False):
    proc = subprocess.run([binary, root, *args], capture_output=True, timeout=5,
                          input=json.dumps(body).encode() if body is not None else b"")
    assert (proc.returncode != 0) == fail, (args, proc.stderr)
    if not fail and proc.stdout:
        return json.loads(proc.stdout)


def status():
    return call("graph-batch-status", "scan")


def wait(check):
    end = time.monotonic() + 12
    while time.monotonic() < end:
        if check():
            return
        time.sleep(.025)
    raise AssertionError(status())


def result(index):
    return root / f"graph-v1-scan-{index:02}.json"


with tempfile.TemporaryDirectory(prefix="批次 测试 ") as folder:
    root = Path(folder)
    active = root / ".graph-batch.json"
    for bad in [[], [{}]*65, [{}, {"unknown":1}], [{"seed":None}], [{"seed":-1}],
                [{"parameters":dict(params, retain=2)}], [{"amount":1000001}]]:
        call("graph-batch", "scan", body=dict(plan, cases=bad), fail=True)
        assert not active.exists()
    tmp = root / ".graph-batch.tmp"
    tmp.mkdir()
    call("graph-batch", "scan", body=plan, fail=True)
    assert not active.exists()
    tmp.rmdir()
    tmp.write_text("partial")
    assert call("graph-batch", "scan", body=plan)["new"]
    assert not call("graph-batch", "scan", body=plan)["new"]
    call("graph-result", "scan-01", fail=True)
    call("graph-result", "../illegal", fail=True)
    call("serve-engine", "0", fail=True)
    call("graph-web", "10", fail=True)
    call("graph-batch", "scan", body=dict(plan, cases=[{}]), fail=True)
    call("graph-batch", "other", body=plan, fail=True)
    call("graph-submit", "scan-03", body=base, fail=True)
    original = active.read_bytes()
    changed = json.loads(original)
    changed["snapshots"][0] = "{}"
    active.write_text(json.dumps(changed))
    call("graph-batch-status", "scan", fail=True)
    active.write_bytes(original)
    engine = subprocess.Popen([binary, root, "graph-engine", "25"])
    try:
        wait(lambda: status()["cases"][1]["status"] == "running" and
             json.loads((root / ".graph-slot.json").read_bytes()).get("checkpoint"))
        first = result(1).stat().st_mtime_ns
    finally:
        engine.kill()
        engine.wait(timeout=3)
    engine = subprocess.Popen([binary, root, "graph-engine"])
    try:
        wait(lambda: status()["finished"])
        assert [c["status"] for c in status()["cases"]] == [
            "completed","interrupted","completed","completed"]
        assert not call("graph-batch","scan",body=plan)["new"]
        assert first == result(1).stat().st_mtime_ns
        assert call("graph-result","scan-01") == json.loads(result(1).read_bytes())["state"]["Completed"]
        call("graph-result","scan-02",fail=True)
        assert json.loads(result(2).read_bytes())["checkpoint"]["frame"]["round"] >= 1
        subprocess.run([binary,root,"graph-recover","scan-02","continued"],check=True,timeout=3)
        continued = root / "graph-v1-continued.json"
        wait(continued.exists)
        for path, seed, factor in [(result(1),11,1),(continued,42,1),(result(3),11,2),(result(4),11,-1)]:
            values = json.loads(path.read_bytes())["state"]["Completed"]["observations"][0]["signal"]
            assert len(values) == 40
            for value in values:
                seed = (1664525*seed + 1013904223) % (1<<32)
                assert value == seed / (1<<32) * factor
        call("graph-batch", "next", body=dict(plan, cases=[{}]*64))
        wait(lambda: call("graph-batch-status","next")["finished"])
        assert all(c["status"] == "completed" for c in call("graph-batch-status","next")["cases"])
        print("PASS batch admission, retry, restart, explicit recovery and 64 sequential tasks")
    finally:
        engine.kill()
        engine.wait(timeout=3)

# A directory or a damaged record at a reserved result path is not proof of
# completion. The engine must stop before the next case and keep the queue.
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    call("graph-batch", "scan", body=plan)
    for damage in ("directory", "bad-json", "wrong-task", "pending"):
        if damage == "directory":
            result(1).mkdir()
        elif damage == "bad-json":
            result(1).write_text("{")
        else:
            snapshot = json.loads((root / ".graph-batch.json").read_bytes())["snapshots"][0]
            result(1).write_text(json.dumps(dict(id="scan-01" if damage == "pending" else "unrelated", snapshot=snapshot,
                engine="input-graph/0.1.0", state="Pending" if damage == "pending" else {"Failed":"graph_interrupted"})))
        call("graph-engine", fail=True)
        assert (root / ".graph-batch.json").exists() and not result(2).exists()
        if damage == "directory":
            result(1).rmdir()
        else:
            result(1).unlink()
    print("PASS damaged batch result path cannot skip a reserved case")
