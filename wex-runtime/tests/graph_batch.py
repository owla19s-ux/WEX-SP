"""Linux process tests for durable sequential batches. No network required."""
import fcntl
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


def with_progress(*args, body=None):
    proc = subprocess.run([binary,root,*args,"--progress"],capture_output=True,timeout=10,
                          input=json.dumps(body).encode() if body is not None else b"")
    assert proc.returncode == 0, (args,proc.stderr)
    return json.loads(proc.stdout), [json.loads(line) for line in proc.stderr.splitlines()]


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


def sweep(restart):
    global root
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        spec = json.loads((Path(__file__).resolve().parents[2] / "docs/research/sweep65.json").read_bytes())
        for change in [dict(budget=64), dict(seed=2**32-1), dict(seeds=0),
                       dict(extra=True), dict(batch_size=65), dict(seeds=2**64-1)]:
            call("research-create", "demo", body=dict(spec, **change), fail=True)
        call("research-create", "demo", body=spec)
        call("research-create", "demo", body=spec)
        call("research-create", "demo", body=dict(spec, seed=12), fail=True)
        manifest = root / "research-demo.json"
        saved = manifest.read_bytes()
        # Reconstruct the original random-v1 field order and checksum independently.
        old = dict(generator=spec["generator"], order=spec["order"], base=json.loads(json.dumps(spec["base"], sort_keys=True)),
                   amounts=list(map(float, spec["amounts"])), seed=11, seeds=13,
                   budget=65, batch_size=64)
        digest = 0xcbf29ce484222325
        for byte in json.dumps(["research-v1", "demo", old], separators=(",", ":")).encode():
            digest = ((digest ^ byte) * 0x100000001b3) % (1 << 64)
        assert json.loads(saved)["checksum"] == digest
        manifest.write_bytes(saved.replace(b'"budget":65', b'"budget":66'))
        call("research-step", "demo", fail=True)
        manifest.write_bytes(saved)
        assert call("research-status","demo")["submitted"] == 0
        assert not (root / ".graph-batch.json").exists()
        space = call("research-space")
        assert space["available_bytes"] > 0
        assert space["logical_bytes"] == manifest.stat().st_size
        assert space["allocated_bytes"] == manifest.stat().st_blocks * 512
        for floor in ["-1", "0", "18446744073709551615", "1099511627776"]:
            call("research-run","demo",floor,fail=True)
        assert call("research-status","demo")["submitted"] == 0
        if restart:
            tmp = root / ".graph-batch.tmp"
            tmp.mkdir()
            call("research-step","demo",fail=True)
            tmp.rmdir()
            call("research-step","demo")
            worker = subprocess.Popen([binary,root,"graph-engine"])
            try:
                wait(lambda: (root/"graph-batch-demo-0.json").exists())
            finally:
                worker.kill()
                worker.wait()
            assert call("research-status","demo")["completed"] == 64
            call("research-step","demo","1099511627776",fail=True)
            assert call("research-status","demo")["submitted"] == 64
            assert not (root/".graph-batch.json").exists()
            subprocess.run([binary,root,"research-step","demo"],stdout=subprocess.DEVNULL,
                           check=True,timeout=5)
            assert call("research-step","demo")["submitted"] == 65
        start = time.monotonic()
        worker = subprocess.Popen([binary,root,"graph-engine"])
        try:
            summary = call("research-run","demo","1")
        finally:
            worker.kill()
            worker.wait()
        if not restart:
            import resource
            elapsed = time.monotonic()-start
            size = sum(p.stat().st_size for p in root.iterdir() if p.is_file())
            print(f"sweep65 seconds={elapsed:.4f} bytes={size} max_child_kib={resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss}",flush=True)
        assert summary == call("research-run","demo") == call("research-status","demo")
        assert summary["finished"] and summary["completed"] == 65
        assert call("research-run","demo","1099511627776") == summary
        usage = call("research-space")
        assert usage["logical_bytes"] == sum(p.stat().st_size for p in root.iterdir() if p.is_file())
        notices = list((root/".graph-outbox").iterdir())
        assert len(notices) == usage["notice_files"] == 65
        assert usage["runtime_allocated_bytes"] == usage["allocated_bytes"] + sum(
            p.stat().st_blocks * 512 for p in notices)
        assert usage["runtime_logical_bytes"] == usage["logical_bytes"] + sum(
            p.stat().st_size for p in notices)
        received = root/".graph-received"
        received.mkdir()
        notices[0].rename(received/notices[0].name)
        moved = call("research-space")
        assert moved["notice_files"] == 65
        assert moved["runtime_allocated_bytes"] == usage["runtime_allocated_bytes"]
        print("PASS disk floor, resume and notice-aware directory usage",usage,flush=True)
        assert len(list(root.glob("graph-v1-*.json"))) == 65
        results = []
        for i in range(65):
            task = f"demo-{i//64*64}-{i%64+1:02}"
            record = json.loads((root/f"graph-v1-{task}.json").read_bytes())
            snap = json.loads(record["snapshot"])
            assert snap["amount"] == i//13+1 and snap["input"]["random"] == 11+i%13
            results.append(call("graph-result",task))
        return summary,results


reference = sweep(False)
assert reference == sweep(True)

with tempfile.TemporaryDirectory(prefix="local run ") as folder:
    root = Path(folder)
    spec = json.loads((Path(__file__).resolve().parents[2] / "docs/research/sweep65.json").read_bytes())
    call("research-create", "demo", body=spec)
    call("research-local","demo","1099511627776",fail=True)
    assert call("research-status","demo")["submitted"] == 0
    start = time.monotonic()
    with (root/".graph-engine.lock").open("r+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        call("research-local","demo",fail=True)
        assert not (root/".graph-batch.json").exists()
    first = call("research-local-step","demo","1")
    assert first["submitted"] == first["completed"] == 64 and not first["finished"]
    window = call("research-window","demo","63")
    assert window["start"] == 0 and window["batch"]["finished"] and window["count"] == 64
    assert call("research-window","demo","64")["batch"] is None
    call("research-window","demo","65",fail=True)
    assert not (root/".graph-batch.json").exists()
    call("research-local","demo","1099511627776",fail=True)
    assert call("research-status","demo") == first
    summary = call("research-local","demo","1")
    elapsed = time.monotonic()-start
    assert summary == reference[0] == call("research-local","demo")
    assert [call("graph-result",f"demo-{i//64*64}-{i%64+1:02}") for i in range(65)] == reference[1]
    earlier = root/"graph-v1-demo-0-01.json"
    saved_record = earlier.read_bytes()
    earlier.write_text("damaged")
    assert call("research-window","demo","64")["batch"]["cases"][0]["id"] == "demo-64-01"
    call("research-window","demo","0",fail=True)
    call("research-status","demo",fail=True)
    earlier.write_bytes(saved_record)
    usage = call("research-space")
    assert call("research-verify","demo","check")["verified"] == 65
    grouped, checkpoints = with_progress("research-verify","demo","grouped","--checkpoint-every","16")
    assert grouped["verified"] == grouped["replayed_now"] == 65
    assert [event["scanned"] for event in checkpoints] == [16,32,48,64,65]
    assert checkpoints[-1] == grouped
    assert with_progress("research-verify","demo","grouped")[1] == []
    print("PASS 65 verified, 5 durable checkpoints at interval 16, no writes on finished restart")
    assert usage["notice_files"] == 0 and not (root/".graph-outbox").exists()
    print(f"PASS local 64+1, replay, restart, parity seconds={elapsed:.4f} usage={usage}",flush=True)
    (root/".graph-received").mkdir()
    call("research-local","demo",fail=True)

with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    call("research-create","demo",body=dict(spec,amounts=[1],seeds=2))
    call("research-step","demo")
    active = root/".graph-batch.json"
    slot = root/".graph-slot.json"
    snapshot = json.loads(active.read_bytes())["snapshots"][0]
    job = dict(id="unrelated",snapshot=snapshot,engine="input-graph/0.1.0",
               state={"Running":dict(round=0,total=40)})
    slot.write_text(json.dumps(job))
    call("research-local","demo",fail=True)
    assert json.loads(slot.read_bytes()) == job
    job["id"] = "demo-0-01"
    slot.write_text(json.dumps(job))
    recovered = call("research-local","demo")
    assert recovered["finished"] and recovered["interrupted"] == recovered["completed"] == 1
    assert not active.exists() and not slot.exists()
    assert call("research-local","demo") == recovered
    print("PASS local interrupted slot finalized once and unrelated slot rejected")



with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    call("research-create","small",body=dict(spec,amounts=[1],seeds=7,batch_size=2))
    for args in [("--batches","0"),("--batches","2","--batches","3"),
                 ("--batches",),("--progress","--progress"),("--checkpoint-every","2")]:
        call("research-local","small",*args,fail=True)
    assert call("research-status","small")["submitted"] == 0
    # An already admitted batch counts, archived batches from previous calls do not.
    call("research-step","small")
    first, events = with_progress("research-local","small","1","--batches","2")
    assert [e["completed"] for e in events] == [2,4]
    assert first == call("research-status","small") and not first["finished"]
    assert call("research-window","small","4")["batch"] is None
    second, events = with_progress("research-local","small","--batches","1")
    assert second["completed"] == 6 and [e["batch_id"] for e in events] == ["small-4"]
    done, events = with_progress("research-local","small","--batches","3")
    assert done["finished"] and done["completed"] == 7 and events[0]["finished"]
    assert with_progress("research-local","small") == (done, [])
    print("PASS bounded local run, cumulative progress, exact batch stop and restart")

def export_rows(*filters):
    data = subprocess.check_output([binary, root, "research-export", "grid", *filters], timeout=5)
    return [json.loads(line) for line in data.splitlines()]


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    grid = json.loads((Path(__file__).resolve().parents[2] / "docs/research/grid.json").read_bytes())
    for change in [dict(parameter_sets=[]), dict(parameter_sets=None), dict(budget=3), dict(seed=1),
                   dict(order="seed-fastest"), dict(parameter_sets=grid["parameter_sets"] +
                       [dict(params, gains=[101])])]:
        call("research-create", "grid", body=dict(grid, budget=8) | change, fail=True)
    call("research-create", "grid", body=grid)
    call("research-export", "grid", fail=True)
    call("research-select", "grid", body=dict(all=[dict(cell="a",metric="last",lower=0,upper=1)]),fail=True)
    call("research-export", "grid", "unknown", fail=True)
    assert call("research-status", "grid")["submitted"] == 0
    worker = subprocess.Popen([binary,root,"graph-engine"])
    try:
        assert call("research-run","grid")["completed"] == 4
    finally:
        worker.kill()
        worker.wait()
    rows = export_rows()
    assert rows == export_rows("completed") and export_rows("failed") == []
    assert [r["index"] for r in rows] == list(range(4))
    assert [r["id"] for r in rows] == ["grid-0-01","grid-0-02","grid-0-03","grid-3-01"]
    for i, row in enumerate(rows):
        assert row["snapshot"]["amount"] == i%2+1
        assert row["snapshot"]["parameters"] == grid["parameter_sets"][i//2]
        report = call("graph-result",row["id"])
        values = report["observations"][0]["signal"]
        assert row["observations"] == [dict(cell="a", minimum=min(values), maximum=max(values),
                                            mean=sum(values)/len(values), last=values[-1])]
    print("PASS offline grid 3+1, ordered export, filters and observation statistics")

    query = json.loads((Path(__file__).resolve().parents[2] / "docs/research/select.json").read_bytes())

    def select(body):
        output = subprocess.check_output([binary,root,"research-select","grid"],
                                         input=json.dumps(body).encode(),timeout=5)
        return [json.loads(line) for line in output.splitlines()]

    call("research-local","grid",fail=True)
    before = {p.name:p.read_bytes() for p in root.iterdir() if p.is_file()}
    assert select(query) == rows[2:]
    condition = query["all"][0]
    assert select(dict(all=[dict(condition,lower=0,upper=0),query["all"][1]])) == []
    assert select(dict(all=[dict(condition,metric="mean",lower=0,upper=1)])) == rows[:2]
    for change in [dict(cell="missing"),dict(metric="typo"),dict(lower=2),dict(extra=1)]:
        call("research-select","grid",body=dict(all=[dict(condition,**change)]),fail=True)
    for bad in [dict(all=[]),dict(query,extra=1),dict(query,max_clipped=None)]:
        call("research-select","grid",body=bad,fail=True)
    def compare(tolerance):
        return call("graph-compare","grid-0-01","grid-3-01",str(tolerance))
    diff = compare(0)
    assert not diff["within_tolerance"]
    assert diff["observations"] == [dict(cell="a",max_abs_delta=3,first_difference=1,
                                          differing_rounds=1)]
    assert compare(3)["within_tolerance"]
    for tolerance in ["-1","NaN","inf"]:
        call("graph-compare","grid-0-01","grid-3-01",tolerance,fail=True)
    call("graph-compare","grid-0-01","missing","0",fail=True)
    assert before == {p.name:p.read_bytes() for p in root.iterdir() if p.is_file()}
    print("PASS read-only selection, cross-batch comparison, tolerance and invalid queries")

    def replay(candidates, fail=False):
        data = "".join(json.dumps(row)+"\n" for row in candidates)
        p = subprocess.run([binary, root, "research-replay", "grid"], input=data,
                           text=True, capture_output=True, timeout=5)
        assert (p.returncode != 0) == fail, p.stderr
        return [json.loads(line) for line in p.stdout.splitlines()]

    candidates = select(query)
    verified = replay(candidates)
    assert [v["index"] for v in verified] == [2,3] and all(v["verified"] for v in verified)
    assert replay(rows[:1]) == replay(rows)[:1]
    for invalid in [[], candidates[::-1], candidates*2, [dict(rows[0],index=4)],
                    [dict(rows[0],snapshot={})], [dict(rows[0],extra=1)]]:
        replay(invalid, fail=True)
    with tempfile.TemporaryDirectory() as other:
        def cross(tolerance="0", fail=False):
            p = subprocess.run([binary, root, "research-compare", "grid", other, "alternate", tolerance],
                               capture_output=True,text=True,timeout=5)
            assert (p.returncode != 0) == fail, p.stderr
            return [json.loads(line) for line in p.stdout.splitlines()]

        subprocess.run([binary,other,"research-create","alternate"],check=True,timeout=5,
                       input=json.dumps(dict(grid,batch_size=2,amounts=[1,3])).encode())
        cross(fail=True)
        worker = subprocess.Popen([binary,other,"graph-engine"])
        try:
            subprocess.run([binary,other,"research-run","alternate"],check=True,timeout=5)
        finally:
            worker.kill()
            worker.wait()
        right = {p.name:p.read_bytes() for p in Path(other).iterdir() if p.is_file()}
        pairs = cross()
        assert [p["within_tolerance"] for p in pairs] == [True,False,True,False]
        assert [p["same_snapshot"] for p in pairs] == [True,False,True,False]
        assert pairs[-1]["right"] == "alternate-2-02" and pairs[-1]["left"] == "grid-3-01"
        assert all(p["within_tolerance"] for p in cross("1"))
        cross("NaN",fail=True)
        assert right == {p.name:p.read_bytes() for p in Path(other).iterdir() if p.is_file()}
    assert before == {p.name:p.read_bytes() for p in root.iterdir() if p.is_file()}
    # Verification derives the complete selection from the original plan.
    verify = ("research-verify", "grid", "full")
    selected = ("research-verify-selected", "grid", "subset")
    state = root / ".research-verify-full.json"
    call(*verify, "0", fail=True)
    call(*verify, "1")
    with (root / ".research-verify-full.lock").open("r+") as lease:
        fcntl.flock(lease, fcntl.LOCK_EX)
        call(*verify,fail=True)
        assert call("research-verify-status","grid","full")["scanned"] == 1
    saved = state.read_bytes()
    progress = call("research-verify-status", "grid", "full")
    assert progress["scanned"] == progress["verified"] == 1 and not progress["finished"]
    call("research-verify-selected", "grid", "full", body=query, fail=True)
    state.write_bytes(saved[:-1])
    call(*verify, fail=True)
    state.write_bytes(saved)
    obstacle = root / ".research-verify-full.tmp"
    obstacle.mkdir()
    call(*verify, "1", fail=True)
    obstacle.rmdir()
    assert state.read_bytes() == saved
    resumed = call(*verify)
    assert resumed["finished"] and resumed["verified"] == 4 and resumed["replayed_now"] == 3
    assert call(*verify)["replayed_now"] == 0
    assert call("research-verify","grid","continuous")["verified"] == resumed["verified"]
    partial = call(*selected, "3", body=query)
    assert partial["scanned"] == 3 and partial["verified"] == 1
    call(*selected, body=dict(query,max_clipped=1), fail=True)
    final = call(*selected, body=query)
    assert final["finished"] and final["verified"] == len(candidates) and final["replayed_now"] == 1
    grouped = ("research-verify","grid","grouped")
    for args in [("--checkpoint-every","0"),("--checkpoint-every","65"),("--batches","1"),
                 ("--checkpoint-every","2","--checkpoint-every","3")]:
        call(*grouped,*args,fail=True)
    call("research-verify-status","grid","grouped","--progress",fail=True)
    limited, events = with_progress(*grouped,"3","--checkpoint-every","2")
    assert [e["scanned"] for e in events] == [2,3] and limited["verified"] == 3
    obstacle = root/".research-verify-grouped.tmp"
    obstacle.mkdir()
    call(*grouped,"--checkpoint-every","64",fail=True)
    obstacle.rmdir()
    assert call("research-verify-status","grid","grouped")["scanned"] == 3
    assert call(*grouped)["replayed_now"] == 1
    chosen, events = with_progress("research-verify-selected","grid","chosen",
                                   "--checkpoint-every","2",body=query)
    assert [e["verified"] for e in events] == [0,2] and chosen["finished"]
    # A scan must not advance the checkpoint across a missing batch.
    last = root/"graph-batch-grid-3.json"
    last.rename(root/"held")
    call("research-verify","grid","retry","--checkpoint-every","2",fail=True)
    assert call("research-verify-status","grid","retry")["scanned"] == 2
    (root/"held").rename(last)
    assert call("research-verify","grid","retry","--checkpoint-every","2")["replayed_now"] == 2
    print("PASS grouped saves, selection, final partial group, write failure and missing batch recovery")
    assert all((root / name).read_bytes() == data for name,data in before.items())
    print("PASS resumable full and selected verification, corrupt checkpoint, failed write and retry")
    # Keep the aggregate statistics unchanged while altering the original trace.
    path = root / "graph-v1-grid-0-01.json"
    changed = json.loads(path.read_bytes())
    changed["state"]["Completed"]["observations"][0]["signal"] = [0,1,0]
    path.write_text(json.dumps(changed))
    assert replay(rows[:1],fail=True)[0]["verified"] is False
    print("PASS cross-directory 3+1 vs 2+2, candidate replay, tamper checks and full trace verification")
    call(*verify, fail=True)
    call("research-verify","grid","fresh",fail=True)
    call(*selected,body=query,fail=True)
    print("PASS changed prefix rejected even for skipped cases and fresh mismatch detected")


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root/".graph-outbox").symlink_to(root, target_is_directory=True)
    call("research-space", fail=True)

# Run the documented local smoke test against the binary built by this test.
import os
script = Path(__file__).resolve().parents[2] / "docs/research/check-offline.sh"
with tempfile.TemporaryDirectory(prefix="offline check ") as tmp:
    bundle = Path(tmp) / "local bundle"
    package = ["bash",script.with_name("package-offline.sh"),bundle]
    env = dict(os.environ, WEX_RUNTIME=str(Path(binary).resolve()), TMPDIR=tmp)
    subprocess.run(package,check=True,timeout=10,env=env)
    assert subprocess.run(package,capture_output=True,timeout=10,env=env).returncode != 0
    moved = bundle.rename(Path(tmp) / "copied bundle")
    for sample in ["edges.json", "edges-packed.json", "queue.json"]:
        assert (moved/"docs/research"/sample).read_bytes() == script.with_name(sample).read_bytes()
    env.pop("WEX_RUNTIME")
    subprocess.run(["bash",moved/"check.sh"],check=True,timeout=40,env=env)
    print("PASS relocated offline bundle and overwrite protection")

examples = Path(__file__).resolve().parents[2] / "docs/research"
edges = json.loads((examples/"edges.json").read_bytes())
queue = json.loads((examples/"queue.json").read_bytes())
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    call("research-create","grid",body=grid)
    create = ("research-queue-create","demo")
    run = ("research-queue-run","demo")
    status_cmd = ("research-queue-status","demo")
    call(*create,body=queue,fail=True)
    for change in [dict(budget=3),dict(batch_size=2),dict(order="seed-fastest"),
                   dict(base=dict(edges["base"], edges=[edges["base"]["edges"][0]]*2)),
                   dict(base=dict(edges["base"], edges=edges["base"]["edges"]*32))]:
        call("research-create","edges",body=dict(edges,**change),fail=True)
    call("research-create","edges",body=edges)
    for change in [dict(plans=[]),dict(plans=["grid","grid"]),dict(plans=["../grid"]),
                   dict(budget=7),dict(extra=True)]:
        call(*create,body=dict(queue,**change),fail=True)
    empty = call(*create,body=queue)
    assert empty == call(*create,body=queue) == call(*status_cmd)
    assert empty["total"] == 8 and empty["completed"] == 0
    call(*create,body=dict(queue,plans=["edges","grid"]),fail=True)
    call(*run,"1099511627776",fail=True)
    assert not (root/".graph-batch.json").exists()
    # Validate later plans before admitting the first one.
    later = root/"research-edges.json"
    original = later.read_bytes()
    later.write_bytes(original[:-1])
    call(*run,fail=True)
    later.unlink()
    call("research-create","edges",body=dict(edges,amounts=[2]))
    call(*run,fail=True)
    later.write_bytes(original)
    assert call("research-status","grid")["submitted"] == 0
    partial,events = with_progress(*run,"1","--batches","3")
    assert [v["batch_id"] for v in events] == ["grid-0","grid-3","edges-0"]
    assert partial["completed"] == 5 and not partial["finished"]
    assert partial == call(*status_cmd)
    assert call("research-window","edges","1")["batch"] is None
    done,events = with_progress(*run)
    assert [v["batch_id"] for v in events] == ["edges-1","edges-2","edges-3"]
    assert done["finished"] and done["completed"] == 8 and not done["blocked"]
    assert with_progress(*run) == (done,[])
    assert call("research-verify","edges","check")["verified"] == 4
    for i in range(4):
        record = json.loads((root/f"graph-v1-edges-{i}-01.json").read_bytes())
        assert json.loads(record["snapshot"])["edges"] == [
            edge for n,edge in enumerate(edges["base"]["edges"]) if i & (1<<n)]
    path = root/".research-queue-demo.json"
    path.write_bytes(path.read_bytes().replace(b'"budget":8',b'"budget":9'))
    call(*run,fail=True)
    print("PASS multi-plan budget, order, stop across plans, restart, queue corruption and edge masks")

with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    call("research-create","grid",body=grid)
    call("research-create","edges",body=edges)
    call(*create,body=queue)
    call("research-local-step","grid")
    path = root/"graph-v1-grid-0-01.json"
    record = json.loads(path.read_bytes())
    record["state"] = {"Failed":"graph_interrupted"}
    path.write_text(json.dumps(record))
    call(*run,fail=True)
    assert call(*status_cmd)["blocked"]
    assert call("research-status","grid")["submitted"] == 3
    assert call("research-status","edges")["submitted"] == 0
    print("PASS interrupted history stops later batches and independent plans")


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    nodes = [f"x{n}" for n in range(64)]
    domain = dict(edges["base"],nodes=nodes,source=nodes[0],observers=[nodes[-1]],
                  edges=[{"from":a,"to":b,"weight":1} for a,b in zip(nodes,nodes[1:])])
    huge = dict(edges,base=domain,budget=2**64-1)
    call("research-create","bad",body=dict(huge,amounts=[1,2]),fail=True)
    for name in ["big1","big2"]:
        call("research-create",name,body=huge)
    call("research-estimate","big1",fail=True)
    call(*create,body=dict(plans=["big1","big2"],budget=2**64-1),fail=True)
    assert not (root/".graph-batch.json").exists()
    print("PASS edge domain and aggregate count overflow rejected before execution")


def estimate(*args, events=None, fail=False):
    data = b""
    if events is not None:
        args = (*args,"--from-progress")
        data = b"".join(json.dumps(event).encode()+b"\n" for event in events)
    p = subprocess.run([binary,root,*args],input=data,capture_output=True,timeout=5)
    assert (p.returncode != 0) == fail, (args,p.stderr)
    if not fail:
        return json.loads(p.stdout)


with tempfile.TemporaryDirectory(prefix="budget ") as folder:
    root = Path(folder)
    packed = json.loads((examples/"edges-packed.json").read_bytes())
    for name, definition in [("single",edges),("packed",packed)]:
        call("research-create",name,body=definition)
    call("research-queue-create","pair",body=dict(plans=["single","packed"],budget=8))
    estimate_queue = ("research-queue-estimate","pair")
    before = {p.name:p.read_bytes() for p in root.iterdir()}
    budget = estimate(*estimate_queue)
    assert budget["cases"] == 8 and budget["batches"] == 6
    assert budget["rounds"] == budget["observed_values"] == 24
    assert budget["estimated_seconds"] is None and budget["available_bytes"] > 0
    assert estimate("research-estimate","packed")["batches"] == 2
    assert before == {p.name:p.read_bytes() for p in root.iterdir()}
    cmd = ("research-queue-run","pair")
    partial,events = with_progress(*cmd,"--batches","5")
    assert partial["completed"] == 7 and [e["batch_id"] for e in events][-1] == "packed-0"
    assert call("research-window","packed","3")["batch"] is None
    calibrated = estimate(*estimate_queue,events=events)
    assert calibrated["estimated_seconds"] > 0 and calibrated["estimated_allocated_bytes"] > 0
    assert [p["sample_cases"] for p in calibrated["plans"]] == [4,3]
    assert estimate(*estimate_queue,events=events[:1])["estimated_seconds"] is None
    for invalid in [[],events*2,[dict(events[0],id="other")],[dict(events[0],extra=1)],
                    [dict(events[0],plan_checksum="changed")]]:
        estimate(*estimate_queue,events=invalid,fail=True)
    done,tail = with_progress(*cmd)
    assert done["finished"] and done["completed"] == 8
    assert [event["batch_id"] for event in tail] == ["packed-3"]
    full = estimate(*estimate_queue,events=events+tail)
    actual = sum(p.stat().st_blocks*512 for p in root.glob("graph-*.json"))
    assert full["estimated_allocated_bytes"] == actual
    assert call("research-verify","packed","recheck")["verified"] == 4
    pairs = subprocess.check_output([binary,root,"research-compare","single",root,"packed","0"],timeout=5)
    assert all(row["within_tolerance"] and row["same_snapshot"]
               for row in map(json.loads,pairs.splitlines()))
    call("graph-batch","badmask",body=dict(base=edges["base"],cases=[dict(mask=1)]),fail=True)
    call("research-create","crossing",body=dict(packed,amounts=[1,2],budget=8))
    assert call("research-local","crossing")["completed"] == 8
    for i in range(8):
        saved = json.loads((root/f"graph-v1-crossing-{i//3*3}-{i%3+1:02}.json").read_bytes())
        snap = json.loads(saved["snapshot"])
        assert snap["amount"] == 1+i//4
        assert snap["edges"] == [edge for n,edge in enumerate(edges["base"]["edges"]) if i & (1<<n)]
    print("PASS read-only estimates, measured projections and 4 vs 2 batches",full,flush=True)

layout = json.loads((examples/"layout.json").read_bytes())
pool = json.loads((examples/"pool.json").read_bytes())
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    for change in [dict(columns=0),dict(columns=3),dict(min_nodes=1),dict(max_nodes=5),
                   dict(min_nodes=4,max_nodes=3),dict(unknown=True)]:
        call("research-create","invalid",body=dict(layout,layout=dict(layout["layout"],**change)),fail=True)
    call("research-create","invalid",body=dict(layout,budget=3),fail=True)
    call("research-create","invalid",body=dict(grid,layout=layout["layout"]),fail=True)
    for name,plan_id,spec in [("left","layout",layout),("right","packed",packed)]:
        (root/name).mkdir()
        subprocess.run([binary,root/name,"research-create",plan_id],input=json.dumps(spec).encode(),
                       check=True,timeout=5,capture_output=True)
    for change in [dict(budget=7),dict(jobs=pool["jobs"]*2,budget=16),
                   dict(jobs=[dict(directory="../left",plan="layout")]),
                   dict(jobs=[pool["jobs"][0],dict(directory="right",plan="missing")])]:
        call("research-pool","2",body=dict(pool,**change),fail=True)
    for workers in ["0","9"]:
        call("research-pool",workers,body=pool,fail=True)
    assert not list(root.glob("*/graph-v1-*"))
    result = call("research-pool","2",body=pool)
    assert [s["id"] for s in result["plans"]] == ["layout","packed"]
    assert result["completed"] == 8 and result["workers"] == 2
    assert call("research-pool","2",body=pool) == result
    root = root/"left"
    assert call("research-verify","layout","check")["verified"] == 4
    rows = subprocess.check_output([binary,root,"research-export","layout"],timeout=5)
    rows = list(map(json.loads,rows.splitlines()))
    assert [r["snapshot"]["nodes"] for r in rows] == [list(s) for s in ["ad","abd","acd","abcd"]]
    assert [len(r["snapshot"]["edges"]) for r in rows] == [0,4,4,8]
    assert all({e["from"],e["to"]} != {"b","c"} for r in rows for e in r["snapshot"]["edges"])
    original = root/"graph-v1-layout-0-02.json"
    bad_record = json.loads(original.read_bytes())
    bad_record["snapshot"] = "{}"
    original.write_text(json.dumps(bad_record))
    call("research-verify","layout","check",fail=True)
    call("research-export","layout",fail=True)
    print("PASS bounded two-directory pool, deterministic layout order and archived identity checks")

# Use the packaged loopback handler with the freshly built Rust CLI.
from urllib.request import Request, build_opener, ProxyHandler
from urllib.error import HTTPError
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    package = root/"offline"
    work = root/"work"
    work.mkdir()
    env = dict(os.environ,WEX_RUNTIME=str(Path(binary).resolve()))
    subprocess.run(["bash",examples/"package-offline.sh",package],check=True,env=env,timeout=10)
    env.pop("WEX_RUNTIME")
    desk = subprocess.Popen([sys.executable,"-I",package/"docs/research/desk.py",work],
                            stdout=subprocess.PIPE,text=True,env=env)
    try:
        import select
        assert select.select([desk.stdout],[],[],5)[0]
        url,token = desk.stdout.readline().strip().split("/#")
        assert url.startswith("http://127.0.0.1:") and token
        client = build_opener(ProxyHandler({}))
        assert "实验工作台" in client.open(url+"/",timeout=5).read().decode()
        def post(action, name="layout", kind="plan", origin=url, key=token, expected=200, **args):
            data = json.dumps(dict(action=action,name=name,kind=kind,**args)).encode()
            req = Request(url+"/api",data=data,headers={"Content-Type":"application/json",
                           "Origin":origin,"X-Session":key})
            try:
                with client.open(req,timeout=10) as response:
                    assert response.status == expected
                    return json.load(response)
            except HTTPError as exc:
                assert exc.code == expected, (exc.code,exc.read())
        post("sample",key="wrong",expected=403)
        post("sample",origin="http://example.invalid",expected=403)
        post("sample",name="../escape",expected=400)
        assert not post("list")["items"]
        assert post("sample")["submitted"] == 0
        assert post("estimate")["cases"] == 4
        post("run",batches=65,expected=400)
        assert post("run")["completed"] == 3
        assert post("status")["completed"] == 3
        post("create","grid",source=json.dumps(grid))
        post("create","pair","queue",source=json.dumps(dict(plans=["layout","grid"],budget=8)))
        assert post("run","pair","queue",batches=3)["completed"] == 8
        assert len(post("list")["items"]) == 3
        print("PASS packaged loopback desk, session isolation, plan and queue controls")
    finally:
        desk.terminate()
        desk.wait(timeout=5)
