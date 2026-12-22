#!/usr/bin/env python3
"""Loopback-only controls for one trusted offline runtime directory."""
import argparse
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = Path(__file__).resolve().parent
ID = re.compile(r"[a-z0-9_-]{1,40}")
writer = threading.Lock()


def run(binary, directory, *args, data=None):
    p = subprocess.run([binary, directory, *args], input=data or b"", capture_output=True,
                       start_new_session=os.name != "nt",
                       creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
    if p.returncode:
        raise ValueError(p.stderr.decode(errors="replace")[:500] or "运行失败")
    return json.loads(p.stdout)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, payload):
        html = isinstance(payload, bytes)
        data = payload if html else json.dumps(payload, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", ("text/html" if html else "application/json")+"; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Content-Security-Policy",
                         "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; "
                         "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.headers.get("Host") != self.server.host or self.path != "/":
            return self.reply(404, {})
        self.reply(200, (HERE/"desk.html").read_bytes())

    def do_POST(self):
        s = self.server
        if (self.path != "/api" or self.headers.get("Host") != s.host
                or self.headers.get("Origin") != "http://"+s.host
                or self.headers.get("X-Session") != s.token
                or self.headers.get_content_type() != "application/json"):
            return self.reply(403, {"error":"请从终端重新打开本次管理地址"})
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 < size <= 1024 * 1024:
                raise ValueError("请求大小无效")
            req = json.loads(self.rfile.read(size))
            if not isinstance(req, dict):
                raise ValueError("请求无效")
            result = self.action(**req)
        except (ValueError, TypeError, OSError) as exc:
            return self.reply(400, {"error":str(exc)})
        self.reply(200, result)

    def action(self, action, kind="plan", name="", batches=1, floor=128, source=None):
        s = self.server
        if action == "list":
            items = []
            for p in sorted(s.root.iterdir()):
                if p.is_symlink() or not p.is_file():
                    continue
                for prefix, category in [("research-", "plan"), (".research-queue-", "queue")]:
                    if p.name.startswith(prefix) and p.name.endswith(".json"):
                        key = p.name[len(prefix):-5]
                        if ID.fullmatch(key):
                            items.append({"kind":category, "name":key})
            return {"directory":str(s.root), "items":items}
        if kind not in ("queue","plan") or not ID.fullmatch(name):
            raise ValueError("名称须为 1–40 位小写字母、数字、下划线或短横线")
        prefix = "research-queue-" if kind == "queue" else "research-"
        def invoke(op, *args, data=None):
            return run(s.binary, s.root, prefix+op, name, *args, data=data)
        if action == "status":
            return invoke("status")
        if action == "estimate":
            return invoke("estimate")
        if not writer.acquire(blocking=False):
            raise ValueError("正在执行其他操作，请稍后刷新")
        try:
            if action == "sample" and kind == "plan":
                return invoke("create", data=(HERE/"layout.json").read_bytes())
            if action == "create" and isinstance(source,str):
                return invoke("create", data=source.encode())
            if (action == "run" and type(batches) is int and 1 <= batches <= 64
                    and type(floor) is int and 1 <= floor <= 1048576):
                return invoke("run" if kind == "queue" else "local",
                              str(floor), "--batches", str(batches))
            raise ValueError("操作或参数无效")
        finally:
            writer.release()


class Desk(ThreadingHTTPServer):
    daemon_threads = False


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    root = args.directory.resolve(strict=True)
    base = HERE.parent.parent
    default = base/"wex-runtime"
    if not default.is_file():
        default = base/"wex-server/target/debug/wex-runtime"
    binary = Path(os.environ.get("WEX_RUNTIME",default)).resolve(strict=True)
    if not root.is_dir() or not binary.is_file():
        parser.error("请指定已有运行目录和可用的 WEX_RUNTIME")
    with Desk(("127.0.0.1",0), Handler) as s:
        s.root, s.binary = root, binary
        s.host = "127.0.0.1:"+str(s.server_port)
        s.token = secrets.token_urlsafe(32)
        print("http://"+s.host+"/#"+s.token,flush=True)
        try:
            s.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
