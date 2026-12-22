"""Console entry point for the portable experiment desk."""
import argparse
import logging
import os
from pathlib import Path
import secrets
import sys

import desk


def serve(base, browser):
    desk.HERE = base / "web"
    binary = (base / "bin/wex-runtime.exe").resolve(strict=True)
    config = base / "config/data-dir.txt"
    config.parent.mkdir(exist_ok=True)
    try:
        with config.open("x", encoding="utf-8") as f:
            f.write("data\n")
    except FileExistsError:
        pass
    name = config.read_text(encoding="utf-8-sig").strip()
    if not name or len(name.splitlines()) != 1 or name.startswith(("\\\\", "//")):
        raise ValueError("请在 config/data-dir.txt 填写一个本地目录")
    root = (base / name).resolve()
    root.mkdir(parents=True, exist_ok=True)
    with desk.Desk(("127.0.0.1", 0), desk.Handler) as server:
        server.root, server.binary = root, binary
        server.host = f"127.0.0.1:{server.server_port}"
        server.token = secrets.token_urlsafe(32)
        url = f"http://{server.host}/#{server.token}"
        logging.info("Desk started on %s", server.host)
        print(url, flush=True)
        if browser:
            print("数据目录", root)
            print("请保持此窗口开启。若浏览器未打开，请复制上方地址。任务结束后按 Ctrl+C 退出。")
            try:
                os.startfile(url)
            except OSError:
                logging.warning("Could not open default browser")
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
    logging.info("Desk stopped")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--no-browser", action="store_true")
    args = parser.parse_args()
    base = Path(sys.executable).resolve().parent
    try:
        (base / "logs").mkdir(exist_ok=True)
        logging.basicConfig(filename=base / "logs/desk.log", encoding="utf-8",
                            level=logging.INFO, format="%(asctime)s %(message)s")
        serve(base, not args.no_browser)
    except (OSError, ValueError) as exc:
        logging.exception("Startup failed")
        if not args.no_browser:
            input(f"启动失败 {exc}，按回车退出")
        raise SystemExit(1)
