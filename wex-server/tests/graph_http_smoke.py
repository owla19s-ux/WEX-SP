#!/usr/bin/env python3
"""Loopback graph task regression; run with target/debug/wex-sp-parity."""
import json
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

def check(binary):
    with tempfile.TemporaryDirectory() as work:
        with subprocess.Popen([binary, work, "serve", "0"], stdout=subprocess.PIPE,
                              text=True) as server:
            try:
                origin = server.stdout.readline().strip().split(" ", 1)[1]
                def request(method, route, spec=None, site="same-origin"):
                    data = None if spec is None else json.dumps(spec).encode()
                    req = Request(origin + route, data=data, method=method, headers={
                        "Origin": origin, "Sec-Fetch-Site": site,
                        "X-WEX-Demo": "1", "Content-Type": "application/json",
                    })
                    try:
                        with urlopen(req, timeout=3) as response:
                            return response.status, json.load(response)
                    except HTTPError as error:
                        return error.code, json.load(error)

                full = {"format": "fixed-pulse-v1", "nodes": ["q", "z"],
                        "edges": [{"from": "q", "to": "z", "weight": 2},
                                  {"from": "z", "to": "q", "weight": 3}],
                        "source": "q", "route": "copy", "amount": 0.5,
                        "rounds": 5, "observers": ["q", "z"]}
                cut = {**full, "edges": full["edges"][:1]}
                base = "/demo/v1/graph-tasks/"
                assert request("PUT", base + "closed", full, site="cross-site")[0] == 403
                for task, spec in [("closed", full), ("cut", cut), ("invalid", {**full, "extra": 1})]:
                    assert request("PUT", base + task, spec) == (202, {"id": task, "status": "pending"})
                assert request("PUT", base + "closed", cut)[0] == 409
                assert request("PUT", base + "closed", full)[0] == 200

                for task, expected in [("closed", [0.5, 0, 3, 0, 18]), ("cut", [0.5, 0, 0, 0, 0])]:
                    for attempt in range(100):
                        code, response = request("GET", base + task + "/result")
                        if code == 200:
                            break
                        assert code == 409, (code, response)
                        time.sleep(0.01)
                    assert code == 200, (code, response)
                    assert response["id"] == task and response["status"] == "completed"
                    assert response["result"]["observations"][0] == {"cell": "q", "signal": expected}
                for attempt in range(100):
                    code, response = request("GET", base + "invalid")
                    if response.get("status") == "interrupted":
                        break
                    time.sleep(0.01)
                assert (code, response) == (200, {
                    "id": "invalid", "status": "interrupted", "error": "invalid_graph_spec"})
                assert request("GET", base + "absent")[0] == 404
                with ThreadPoolExecutor(max_workers=8) as pool:
                    codes = list(pool.map(lambda _: request("PUT", base + "race", full)[0], range(16)))
                assert sorted(codes) == [200] * 15 + [202], codes
                expected_result = request("GET", base + "closed/result")
                server.kill()
                server.wait(timeout=3)
                root = Path(work)
                # Deterministic orphan fixture, independent of worker timing.
                record = json.loads((root / "graph-v1-closed.json").read_text())
                record.update(id="orphan", state="Pending")
                (root / "graph-v1-orphan.json").write_text(json.dumps(record))
                with subprocess.Popen([binary, work, "serve", "0"], stdout=subprocess.PIPE,
                                      text=True) as restarted:
                    try:
                        origin = restarted.stdout.readline().strip().split(" ", 1)[1]
                        assert request("GET", base + "closed/result") == expected_result
                        assert request("PUT", base + "closed", full)[0] == 200
                        assert request("PUT", base + "closed", cut)[0] == 409
                        assert request("PUT", base + "orphan", full) == (200, {
                            "id": "orphan", "status": "interrupted", "error": "graph_interrupted"})
                        assert request("GET", base + "orphan/result")[0] == 409
                        (root / ".graph-write.tmp").mkdir(exist_ok=True)
                        assert request("PUT", base + "blocked", full)[0] == 500
                        assert request("GET", base + "blocked")[0] == 404
                        (root / ".graph-write.tmp").rmdir()
                        assert request("PUT", base + "blocked", full)[0] == 202
                    finally:
                        restarted.terminate()
                print("PASS graph HTTP: traces, origin, concurrency, restart, orphan, disk error")
            finally:
                server.terminate()

if __name__ == "__main__":
    check(sys.argv[1])
