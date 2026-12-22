"""Run with 64-bit Python on Windows from a source checkout."""
from pathlib import Path
import os
import shutil
import subprocess
import sys

if sys.platform != "win32" or sys.maxsize <= 2**32:
    raise SystemExit("Use Windows x64 Python")
os.chdir(Path(__file__).resolve().parents[1])
out = Path("wex-server/target/portable")
app = out / "WEX-SP"
if app.exists():
    raise SystemExit(f"Move existing {app} aside first to protect any local data")
subprocess.run(["cargo", "build", "--release", "--locked", "-p", "wex-engine",
                "-p", "wex-runtime"], check=True)
subprocess.run([sys.executable, "-m", "PyInstaller", "--onedir", "--name", "WEX-SP",
                "--paths", "docs/research", "--workpath", out / "work",
                "--specpath", out, "--distpath", out, "windows/launcher.py"], check=True)
for folder in ("bin", "web", "config", "logs", "data"):
    (app / folder).mkdir()
for tool in ("wex-runtime.exe", "wex-engine.exe"):
    shutil.copy2(Path("wex-server/target/release") / tool, app / "bin")
for asset in ("desk.html", "layout.json"):
    shutil.copy2(Path("docs/research") / asset, app / "web")
shutil.copy2("windows/README.txt", app)
shutil.copy2(Path(sys.base_prefix) / "LICENSE.txt", app / "PYTHON-LICENSE.txt")
shutil.make_archive(str(out / "WEX-SP-windows-x64"), "zip", out, app.name)
