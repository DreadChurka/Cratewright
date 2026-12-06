"""Run under Xvfb: python3 run_editor_test.py /path/to/sublime_text"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def main(binary):
    here = Path(__file__).resolve().parent
    with tempfile.TemporaryDirectory(prefix="cratewright-test-") as temp:
        base = Path(temp)
        packages = base / ".config/sublime-text/Packages"
        driver = packages / "CratewrightTest"
        driver.mkdir(parents=True)
        shutil.copytree(here.parent / "Cratewright", packages / "Cratewright")
        shutil.copyfile(packages / "Cratewright/.python-version", driver / ".python-version")
        shutil.copyfile(here / "editor_case.py", driver / "editor_case.py")
        for name in ("alpha", "beta"):
            root = base / name
            (root / "src").mkdir(parents=True)
            (root / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n'
            )
            (root / "src/lib.rs").touch()

        runtime = base / "runtime"
        runtime.mkdir(mode=0o700)
        env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=str(base / ".config"),
                   XDG_CACHE_HOME=str(base / ".cache"), XDG_DATA_HOME=str(base / ".local/share"),
                   XDG_STATE_HOME=str(base / ".local/state"), XDG_RUNTIME_DIR=str(runtime),
                   GDK_BACKEND="x11", CRATEWRIGHT_TEST_DIR=temp,
                   RUSTUP_HOME=os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
                   CARGO_HOME=os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")))
        env.pop("WAYLAND_DISPLAY", None)
        with (base / "editor.log").open("w+") as log:
            proc = subprocess.Popen([binary, "--multiinstance", "--stay"], env=env,
                                    stdout=log, stderr=subprocess.STDOUT)
            try:
                result = base / "result.json"
                deadline = time.monotonic() + 60
                while not result.exists() and proc.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.1)
                if not result.exists():
                    log.seek(0)
                    raise RuntimeError(f"No editor test result (exit {proc.poll()})\n{log.read()}")
                data = json.loads(result.read_text())
                for step in data["passed"]:
                    print("PASS", step)
                if "error" in data:
                    raise RuntimeError(data["error"])
                print("Verified in Sublime Text build", data["build"])
            finally:
                if proc.poll() is None:
                    try:
                        proc.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        proc.terminate()
                        proc.wait(timeout=5)


if __name__ == "__main__":
    main(sys.argv[1])
