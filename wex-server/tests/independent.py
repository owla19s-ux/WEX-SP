"""Process-level Linux regression, temporary data and loopback only."""
from contextlib import ExitStack
from http.client import HTTPConnection
from urllib.parse import urlsplit
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError

# Linux path compatibility only. Exercise every process and archive handoff.
def pc_directory(role):
    return tempfile.TemporaryDirectory(prefix=f"格子 实验 {role} ")


binary = sys.argv[1]
# CI builds the standalone runtime from this checkout. Package-only runs
# exercise the same commands through the service compatibility entry point.
runtime = os.environ.get("WEX_RUNTIME", binary)
nodes = [f"board{b}cell{i}" for b in range(5) for i in range(20)]
spec = dict(format="fixed-pulse-v1", nodes=nodes, source=nodes[0],
            edges=[{"from": a, "to": b, "weight": 1} for a, b in zip(nodes, nodes[1:])],
            observers=[nodes[0], nodes[-1]], rounds=100, route="copy", amount=1)
payload = json.dumps(spec).encode()


def compare_offline(snapshot, report):
    # CI supplies the binary built explicitly from the current checkout.
    offline = os.environ.get("WEX_OFFLINE_ENGINE")
    if offline:
        output = sp.run([offline], input=snapshot, capture_output=True, check=True, timeout=5)
        assert json.loads(output.stdout) == report
        print("PASS offline and independent engine parity", json.loads(snapshot)["format"])


def until(check):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.02)
    raise AssertionError(f"timed out: {check}")


def stop(proc):
    if proc.poll() is None:
        proc.kill()
    proc.wait(timeout=3)


with pc_directory("work") as work, ExitStack() as stack:
    root = Path(work)
    slot = root / ".graph-slot.json"
    out = root / ".graph-outbox"
    inbox = root / ".graph-received"

    def launch(*args):
        proc = sp.Popen([runtime if args[0] == "graph-engine" else binary, work, *args], stdout=sp.PIPE, text=True)
        stack.callback(stop, proc)
        return proc

    def serve():
        global origin
        proc = launch("serve-engine", "0")
        origin = proc.stdout.readline().strip().split(" ", 1)[1]
        return proc

    def request(task, data=None, expected=200):
        req = Request(origin + "/demo/v1/graph-tasks/" + task, data=data, headers={
            "Origin": origin, "Sec-Fetch-Site": "same-origin", "X-WEX-Demo": "1",
            "Content-Type": "application/json"}, method="GET" if data is None else "PUT")
        try:
            with urlopen(req, timeout=3) as response:
                assert response.status == expected
                return json.load(response)
        except HTTPError as e:
            assert e.code == expected, (e.code, expected)
            return json.load(e)

    def record(name):
        return root / f"graph-v1-{name}.json"

    # No management server or browser. Start with a durable offline submission.
    sp.run([binary, work, "graph-submit", "solo"], input=payload, check=True, timeout=3)
    engine = launch("graph-engine")
    until(record("solo").exists)
    baseline = json.loads(record("solo").read_bytes())["state"]["Completed"]
    compare_offline(payload, baseline)
    for executable in (runtime, binary):
        report = sp.run([executable, work, "graph-result", "solo"],
                        capture_output=True, check=True, timeout=3)
        assert json.loads(report.stdout) == baseline
    if runtime != binary:
        print("PASS standalone runtime and service CLI read identical reports")
    assert baseline["observations"][1]["signal"] == [0] * 99 + [1]
    stop(engine)

    server = serve()
    assert (inbox / "solo").is_file()
    assert request("live", payload, 202)["phase"] == "queued"
    request("other", payload, 503)
    engine = launch("graph-engine", "20")
    until(lambda: request("live").get("round", 0) > 0)
    duplicate = sp.run([binary, work, "graph-engine"], timeout=2, capture_output=True)
    assert duplicate.returncode != 0 and b"already running" in duplicate.stderr
    request("live", payload)
    request("live", payload + b" ", 409)
    stop(server)
    # Reattach while still in flight. A new submission must bind to the same job.
    first = json.loads(slot.read_bytes())["state"]["Running"]["round"]
    until(lambda: json.loads(slot.read_bytes())["state"]["Running"]["round"] > first)
    server = serve()
    assert request("live", payload)["round"] > first
    stop(server)
    before = json.loads(slot.read_bytes())["state"]["Running"]["round"]
    until(record("live").exists)
    assert 0 < before < 100 and engine.poll() is None
    assert (out / "live").exists() and not (inbox / "live").exists()
    completed = json.loads(record("live").read_bytes())["state"]["Completed"]
    assert completed == baseline
    server = serve()
    assert request("live/result")["result"] == baseline
    assert json.loads((inbox / "live").read_bytes()) == {"id": "live", "status": "completed"}
    assert not (out / "live").exists()
    stamp = record("live").stat().st_mtime_ns
    assert request("live", payload)["status"] == "completed"
    assert record("live").stat().st_mtime_ns == stamp

    # Detach management and archive the immutable result with the engine alive.
    stop(server)
    with pc_directory("vault") as vault, pc_directory("clean") as clean:
        def cli(folder, *args, data=None):
            return sp.run([binary, folder, *args], input=data, capture_output=True,
                          timeout=4, check=True).stdout

        for _ in range(2):
            cli(vault, "graph-archive", work, "trial", "live")
        exported = cli(vault, "graph-export", "trial.live")
        cli(clean, "graph-import", data=exported)
        assert cli(clean, "graph-export", "trial.live") == exported
        assert json.loads(exported)["task"]["state"]["Completed"] == baseline
    assert engine.poll() is None
    server = serve()
    request("lost", payload, 202)
    until(lambda: request("lost").get("checkpoint_round", 0) >= 10)
    stop(engine)
    assert request("lost")["error"] == "graph_interrupted"
    engine = launch("graph-engine")
    until(record("lost").exists)
    assert request("lost", payload)["status"] == "interrupted"
    request("lost/result", expected=409)
    until((inbox / "lost").exists)
    stop(server)
    server = serve()
    assert sorted(p.name for p in inbox.iterdir()) == ["live", "lost", "solo"]
    assert request("lost")["status"] == "interrupted"
    # An interrupted task remains terminal. Explicit recovery creates a new ID.
    original = record("lost").read_bytes()
    frame = json.loads(original)["checkpoint"]["frame"]
    assert 10 <= frame["round"] < 100
    assert request("lost")["checkpoint_round"] == frame["round"]

    def reject_recovery(source, target):
        result = sp.run([binary, work, "graph-recover", source, target],
                        capture_output=True, timeout=4)
        assert result.returncode != 0
        assert not slot.exists()

    reject_recovery("live", "unused")
    reject_recovery("lost", "solo")
    reject_recovery("lost", "lost")
    damaged = json.loads(original)
    damaged["checkpoint"]["frame"]["values"][0] += 1
    record("lost").write_text(json.dumps(damaged))
    reject_recovery("lost", "unused")
    record("lost").write_bytes(original)
    assert not record("unused").exists()
    reply = cli(work, "graph-recover", "lost", "continued").decode()
    assert f"checkpoint={frame['round']}" in reply
    until(record("continued").exists)
    assert request("continued/result")["result"] == baseline
    assert record("lost").read_bytes() == original
    assert "checkpoint" not in json.loads(record("continued").read_bytes())
    reject_recovery("lost", "continued")
    until((inbox / "continued").exists)
    stop(server)
    with pc_directory("vault") as vault:
        cli(vault, "graph-archive", work, "trial", "continued")
        archive = json.loads(cli(vault, "graph-export", "trial.continued"))
        assert archive["task"]["state"]["Completed"] == baseline
    print("PASS explicit recovery, corrupt checkpoint rejection, immutable source and archive")
    print(f"PASS standalone, service killed at {before}, offline completion at 100, replay and engine loss")

# Race independent browser-facing and management processes at one revision.
from concurrent.futures import ThreadPoolExecutor

with pc_directory("work") as work, ExitStack() as stack:
    engine = launch("graph-web", "25")
    direct = engine.stdout.readline().strip().split(" ", 1)[1]
    origin = direct
    request("dual", payload, 202)
    until(lambda: request("dual").get("controllable"))
    def reject_archive(task):
        with pc_directory("vault") as vault:
            attempt = sp.run([binary, vault, "graph-archive", work, "trial", task],
                             capture_output=True, timeout=4)
            assert attempt.returncode != 0 and not list(Path(vault).glob("*.json"))

    reject_archive("dual")  # No export of the live slot.
    # No management process has opened this runtime yet.
    until(lambda: request("dual")["status"] == "completed")
    assert not (Path(work) / ".store.lock").exists()
    with pc_directory("vault") as vault, pc_directory("clean") as clean:
        before = {p.name: p.read_bytes() for p in Path(work).iterdir() if p.is_file()}
        cli(vault, "graph-archive", work, "trial", "dual")
        blob = cli(vault, "graph-export", "trial.dual")
        cli(clean, "graph-import", data=blob)
        assert cli(clean, "graph-export", "trial.dual") == blob
        assert json.loads(blob)["task"]["state"]["Completed"] == baseline
        assert before == {p.name: p.read_bytes() for p in Path(work).iterdir() if p.is_file()}
    print("PASS direct engine archive without a management lock")
    request("race", payload, 202)
    until(lambda: request("race").get("controllable"))
    manager = serve()
    reject_archive("dual")  # Existing management lock remains exclusive.

    def command(base, action, revision):
        req = Request(base + "/demo/v1/graph-tasks/race/control",
                      data=json.dumps(dict(action=action, revision=revision)).encode(),
                      method="POST", headers={"Origin": base, "Sec-Fetch-Site": "same-origin",
                                              "X-WEX-Demo": "1", "Content-Type": "application/json"})
        try:
            with urlopen(req, timeout=3) as reply:
                return reply.status
        except HTTPError as error:
            return error.code

    assert command(origin, "pause", 0) == 202
    until(lambda: request("race").get("phase") == "paused")
    frozen = request("race")
    assert frozen["checkpoint_round"] == frozen["round"]
    with ThreadPoolExecutor(2) as pool:
        codes = list(pool.map(lambda base: command(base, "step", frozen["revision"]), [direct, origin]))
    assert sorted(codes) == [202, 409], codes
    until(lambda: request("race").get("phase") == "paused")
    stepped = request("race")
    assert stepped["round"] == frozen["round"] + 1
    assert stepped["checkpoint_round"] == stepped["round"]
    assert command(origin, "resume", frozen["revision"]) == 409
    assert command(origin, "set-weight", stepped["revision"]) == 400
    stop(manager)
    origin = direct
    assert command(direct, "resume", stepped["revision"]) == 202
    until(lambda: request("race")["status"] == "completed")
    assert request("race/result")["result"] == baseline
    print("PASS simultaneous controls, one accepted step, stale rejection, result parity")

# A paused edit must survive a process death, exactly once, with its original input.
with pc_directory("work") as work, ExitStack() as stack:
    root = Path(work)
    engine = launch("graph-engine", "25")
    manager = serve()
    v2 = dict(spec, format="fixed-pulse-v2",
              parameters=dict(gains=[1] * 100, retain=0, threshold=0))
    request("race", json.dumps(v2).encode(), 202)
    until(lambda: request("race").get("controllable"))
    assert command(origin, "pause", 0) == 202
    until(lambda: request("race").get("phase") == "paused")
    frozen = request("race")

    def post(action, body, expected):
        req = Request(origin + "/demo/v1/graph-tasks/race/" + action,
                      data=json.dumps(body).encode(), method="POST",
                      headers={"Origin": origin, "Sec-Fetch-Site": "same-origin",
                               "X-WEX-Demo": "1", "Content-Type": "application/json"})
        try:
            with urlopen(req, timeout=3) as response:
                assert response.status == expected
                return json.load(response)
        except HTTPError as error:
            assert error.code == expected, error.code
            return json.load(error)

    edit = dict(cell=nodes[-1], gain=-2.5, revision=frozen["revision"])
    post("gain", dict(edit, cell="unknown"), 400)
    post("gain", dict(edit, gain=101), 400)
    blocker = root / ".graph-write.tmp"
    blocker.mkdir()
    post("gain", edit, 500)
    assert request("race") == frozen
    blocker.rmdir()
    changed = post("gain", edit, 200)
    post("gain", edit, 409)
    assert changed["edits"] == [dict(edit, before=1, revision=changed["revision"],
                                    after_round=frozen["round"], source="manager")]
    # Send a different cell edit in the same round. Never read its HTTP reply.
    lost = dict(cell=nodes[-2], gain=2, revision=changed["revision"])
    connection = HTTPConnection(urlsplit(origin).netloc, timeout=3)
    try:
        connection.request("POST", "/demo/v1/graph-tasks/race/gain",
                           body=json.dumps(lost), headers={
                               "Origin": origin, "Sec-Fetch-Site": "same-origin",
                               "X-WEX-Demo": "1", "Content-Type": "application/json"})
        until(lambda: request("race")["revision"] > lost["revision"])
        stop(manager)
    finally:
        connection.close()
    manager = serve()
    reattached = request("race")
    assert reattached["phase"] == "paused" and reattached["round"] == frozen["round"]
    assert reattached["edits"] == changed["edits"] + [dict(
        lost, before=1, revision=reattached["revision"],
        after_round=frozen["round"], source="manager")]
    post("gain", lost, 409)
    assert request("race") == reattached
    changed = reattached
    second = dict(edit, gain=3, revision=changed["revision"])
    latest = post("gain", second, 200)
    assert latest["edits"] == changed["edits"] + [dict(
        second, before=-2.5, revision=latest["revision"],
        after_round=frozen["round"], source="manager")]
    post("gain", second, 409)
    assert command(origin, "step", second["revision"]) == 409
    assert command(origin, "step", latest["revision"]) == 202
    until(lambda: request("race").get("phase") == "paused")
    saved = request("race")
    assert saved["round"] == frozen["round"] + 1 == saved["checkpoint_round"]
    # Cross a round boundary before editing again and losing the engine.
    prior = latest
    third = dict(edit, gain=-4, revision=saved["revision"])
    post("gain", dict(third, revision=prior["revision"]), 409)
    assert request("race") == saved
    latest = post("gain", third, 200)
    assert latest["edits"] == prior["edits"] + [dict(
        third, before=3, revision=latest["revision"],
        after_round=saved["round"], source="manager")]
    post("gain", third, 409)
    stop(engine)
    engine = launch("graph-engine")
    until(record("race").exists)
    source = record("race").read_bytes()
    damaged = json.loads(source)
    damaged["edits"][0]["gain"] = 4
    record("race").write_text(json.dumps(damaged))
    assert post("recover", {"target":"recovered"}, 422)["error"] == "invalid_checkpoint"
    record("race").write_bytes(source)
    blocker.mkdir()
    assert post("recover", {"target":"recovered"}, 500)["error"] == "graph_store_unavailable"
    assert not (root / ".graph-slot.json").exists()
    assert not record("recovered").exists() and record("race").read_bytes() == source
    blocker.rmdir()
    assert post("recover", {"target":"recovered"}, 202)["checkpoint_round"] == saved["round"]
    until(record("recovered").exists)
    assert post("recover", {"target":"recovered"}, 409)["error"] == "recovery_target_exists"
    report = request("recovered/result")
    assert report["edits"] == latest["edits"]
    assert report["result"]["observations"][-1]["signal"] == [0]*99 + [-8]
    stop(manager)
    with pc_directory("vault") as vault, pc_directory("clean") as clean:
        cli(vault, "graph-archive", work, "trial", "recovered")
        blob = cli(vault, "graph-export", "trial.recovered")
        archived = json.loads(blob)
        assert json.loads(archived["task"]["snapshot"]) == v2
        assert archived["task"]["edits"] == latest["edits"]
        archived["task"]["edits"][0]["gain"] = 7
        assert sp.run([binary, clean, "graph-import"], input=json.dumps(archived).encode(),
                      capture_output=True, timeout=4).returncode != 0
        dest = Path(clean) / "graph.trial.recovered.json"
        assert not dest.exists()
        staging = Path(clean) / ".graph-archive.tmp"
        staging.mkdir()
        assert sp.run([binary, clean, "graph-import"], input=blob,
                      capture_output=True, timeout=4).returncode != 0
        assert not dest.exists() and staging.is_dir()
        staging.rmdir()
        staging.write_bytes(blob[:32])  # Interrupted write before rename.
        for _ in range(2):
            cli(clean, "graph-import", data=blob)
            assert cli(clean, "graph-export", "trial.recovered") == blob
            assert not staging.exists()

        # Prove the competing V1 archive is independently valid under this key.
        competing = json.loads(exported)
        competing["task"]["id"] = "recovered"
        with pc_directory("other") as other:
            cli(other, "graph-import", data=json.dumps(competing).encode())
            rival = cli(other, "graph-export", "trial.recovered")
        assert rival != blob
        assert sp.run([binary, clean, "graph-import"], input=rival,
                      capture_output=True, timeout=4).returncode != 0
        assert cli(clean, "graph-export", "trial.recovered") == blob
        assert not (Path(clean) / ".graph-slot.json").exists()
        assert record("race").read_bytes() == source
    print("PASS repeated paused edits, failed writes, recovery retry, replay and clean archive")

# Same control and archive paths as pulse tasks. Pause with nonempty FIFO
# or held-high clocks, then compare every channel against a fresh run.
for plan, channels in [
    (dict(format="capacity-probe-v2", capacity=0, depth=1, gain=2, retain=0, threshold=8,
          inputs=[[10, 0]] * 40), 11),
    (dict(format="clock-probe-v2", inputs=[[i+1, 0.5, 2] for i in range(40)]), 4),
    (dict(format="capacity-probe-v1", capacity=1, depth=2,
          inputs=[[3, -1]] * 40), 7),
    (dict(format="clock-probe-v1", inputs=[[i, 1, 1] for i in range(40)]), 4),
]:
    with pc_directory("probe") as work, ExitStack() as stack:
        root = Path(work)
        payload = json.dumps(plan).encode()
        engine = launch("graph-engine", "30")
        manager = serve()
        request("race", payload, 202)
        until(lambda: request("race").get("round", 0) >= 3)
        assert command(origin, "pause", 0) == 202
        until(lambda: request("race").get("phase") == "paused")
        frozen = request("race")
        assert not frozen["gain_enabled"]
        assert len(frozen["checkpoint_signals"]) == channels
        if channels == 11:
            assert frozen["checkpoint_signals"]["output"] == 20
        elif channels == 7:
            assert frozen["checkpoint_signals"]["actual_2"] == -0.25
        else:
            assert frozen["checkpoint_signals"]["rising_1"] == 0
        assert command(origin, "step", frozen["revision"]) == 202
        until(lambda: request("race").get("phase") == "paused")
        stepped = request("race")
        assert stepped["checkpoint_round"] == frozen["round"] + 1
        stop(engine)
        engine = launch("graph-engine")
        until(record("race").exists)
        source = record("race").read_bytes()
        damaged = json.loads(source)
        memory = damaged["checkpoint"]["memory"]
        if channels == 11:
            memory["receiver"]["output"] = 0
        elif plan["format"] == "clock-probe-v2":
            assert stepped["checkpoint_signals"]["output_1"] == 1
            memory["positive"]["previous"][0] = False
        elif channels == 7:
            memory["capacity"]["transit"][0] = 0
        else:
            memory["clock"]["previous"][0] = False
        record("race").write_text(json.dumps(damaged))
        post("recover", {"target":"restart"}, 422)
        record("race").write_bytes(source)
        post("recover", {"target":"restart"}, 202)
        until(record("restart").exists)
        recovered = request("restart/result")
        assert recovered["format"] == "mechanism-http-result-v1"
        request("continuous", payload, 202)
        until(record("continuous").exists)
        assert recovered["result"] == request("continuous/result")["result"]
        compare_offline(payload, recovered["result"])
        assert record("race").read_bytes() == source
        request("bad", json.dumps(dict(plan, unsupported=1)).encode(), 202)
        until(record("bad").exists)
        assert request("bad")["error"] == "invalid_graph_spec"
        stop(manager)
        with pc_directory("vault") as vault, pc_directory("clean") as clean:
            cli(vault, "graph-archive", work, "trial", "restart")
            blob = cli(vault, "graph-export", "trial.restart")
            cli(clean, "graph-import", data=blob)
            assert cli(clean, "graph-export", "trial.restart") == blob
        print("PASS mechanism pause, step, corruption, restart and archive", plan["format"])

# A deterministic input stream must stay aligned across a paused gain edit
# and a complete engine process replacement.
with pc_directory("stream") as work, ExitStack() as stack:
    root = Path(work)
    engine = launch("graph-engine", "25")
    manager = serve()
    stream = dict(format="input-graph-v1", input={"random":11}, nodes=["a"], edges=[],
                  source="a", amount=1, observers=["a"], rounds=60, route="copy",
                  parameters=dict(gains=[1], retain=0, threshold=0))
    request("race", json.dumps(stream).encode(), 202)
    until(lambda: request("race").get("round", 0) >= 4)
    assert command(origin, "pause", 0) == 202
    until(lambda: request("race").get("phase") == "paused")
    frozen = request("race")
    assert frozen["gain_enabled"]
    changed = post("gain", dict(cell="a", gain=-2, revision=frozen["revision"]), 200)
    stop(engine)
    engine = launch("graph-engine")
    until(record("race").exists)
    post("recover", {"target":"stream"}, 202)
    until(record("stream").exists)
    result = request("stream/result")
    assert result["format"] == "input-graph-http-result-v1"
    assert result["edits"] == changed["edits"]
    seed = 11
    for index, value in enumerate(result["result"]["observations"][0]["signal"]):
        seed = (seed * 1664525 + 1013904223) % (1 << 32)
        assert value == seed / (1 << 32) * (1 if index < frozen["round"] else -2)
    stop(manager)
    with pc_directory("vault") as vault, pc_directory("clean") as clean:
        cli(vault, "graph-archive", work, "trial", "stream")
        blob = cli(vault, "graph-export", "trial.stream")
        cli(clean, "graph-import", data=blob)
        assert cli(clean, "graph-export", "trial.stream") == blob
    print("PASS seeded input, gain edit, process restart and archive replay")

# Management can enqueue while the engine is offline. Loss of the submitting
# service must not discard the queue or duplicate a retry.
with pc_directory("batch") as work, ExitStack() as stack:
    root = Path(work)
    manager = serve()
    def batch_call(name, body=None, expected=200):
        req = Request(origin + "/demo/v1/graph-batches/" + name,
                      data=None if body is None else json.dumps(body).encode(),
                      method="GET" if body is None else "PUT",
                      headers={"Origin":origin, "Sec-Fetch-Site":"same-origin",
                               "X-WEX-Demo":"1", "Content-Type":"application/json"})
        try:
            with urlopen(req, timeout=4) as reply:
                assert reply.status == expected
                return json.load(reply)
        except HTTPError as error:
            assert error.code == expected, error.code
            return json.load(error)
    batch = dict(base=spec, cases=[{}, {"amount":-1}])
    batch_call("trial", dict(batch, cases=[{"seed":0}]), 400)
    batch_call("trial", expected=404)
    assert batch_call("trial", batch, 202)["new"]
    stop(manager)
    manager = serve()
    assert not batch_call("trial", batch)["new"]
    batch_call("trial", dict(batch, cases=[{}]), 409)
    batch_call("other", batch, 503)
    stop(manager)
    engine = launch("graph-engine")
    until(record("trial-02").exists)
    manager = serve()
    until(lambda: batch_call("trial")["finished"])
    for task_id, value in [("trial-01",1),("trial-02",-1)]:
        assert request(task_id+"/result")["result"]["observations"][-1]["signal"][-1] == value
    print("PASS offline manager batch admission, retry, conflicts and detached execution")
