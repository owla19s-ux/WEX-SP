"""Exercise the actual ZIP without using the checkout as working directory."""
from contextlib import contextmanager
import json
from pathlib import Path
import subprocess
import tempfile
import urllib.request
import urllib.error
import zipfile


@contextmanager
def desk(app):
    proc = subprocess.Popen([app / "WEX-SP.exe", "--no-browser"], cwd=app.parent,
                            stdout=subprocess.PIPE)
    try:
        url, token = proc.stdout.readline().decode().strip().split("/#")
        assert url.startswith("http://127.0.0.1:") and token
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(url, timeout=10) as page:
            assert page.read() == (app / "web/desk.html").read_bytes()

        def post(action, name="layout", kind="plan", **kwargs):
            body = json.dumps(dict(action=action, name=name, kind=kind, **kwargs)).encode()
            request = urllib.request.Request(url + "/api", body, {
                "Origin": url, "Content-Type": "application/json", "X-Session": token})
            try:
                with opener.open(request, timeout=15) as response:
                    return json.load(response)
            except urllib.error.HTTPError as exc:
                raise AssertionError((action, exc.code, exc.read())) from exc
        yield post
    finally:
        proc.terminate()
        proc.wait(timeout=10)


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp) / "中文 路径"
    app = root / "WEX-SP"
    data = root / "用户 数据"
    with zipfile.ZipFile("wex-server/target/portable/WEX-SP-windows-x64.zip") as package:
        package.extractall(root)
        with desk(app) as post:
            assert Path(post("list")["directory"]).samefile(app / "data")
        (app / "config/data-dir.txt").write_text(str(data), encoding="utf-8")
        with desk(app) as post:
            assert Path(post("list")["directory"]).samefile(data)
            assert post("sample")["submitted"] == 0
            post("create", "queue", "queue", source='{"plans":["layout"],"budget":4}')
            assert post("run", "queue", "queue")["completed"] == 3
        package.extractall(root)
        with desk(app) as post:
            assert post("status")["completed"] == 3
            assert post("run", "queue", "queue")["completed"] == 4
    def cli(*args):
        return json.loads(subprocess.check_output([app / "bin/wex-runtime.exe", data, *args], timeout=15))
    assert cli("research-space")["available_bytes"] > 0
    assert cli("research-verify", "layout", "resume", "2")["verified"] == 2
    assert cli("research-verify", "layout", "resume")["verified"] == 4
    print("PASS portable ZIP, Unicode paths, upgrade, queue, disk and verification resume")
