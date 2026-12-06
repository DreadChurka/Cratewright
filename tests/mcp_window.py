"""Run against a built native executable on an X11 desktop or under Xvfb."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time


def exercise(client, workspace):
    def send(message):
        client.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        client.stdin.flush()

    def request(method, params, rid):
        send({"method": method, "params": params, "id": rid})
        assert select.select([client.stdout], [], [], 10)[0], method
        response = json.loads(client.stdout.readline())
        assert response.get("id") == rid, response
        return response["result"]

    def call(name, args, rid):
        return request("tools/call", {"name": name, "arguments": args}, rid)

    info = request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "window-test", "version": "1"}}, 1)
    assert info["serverInfo"]["name"] == "Cratewright"
    send({"method": "notifications/initialized"})
    tools = request("tools/list", {}, 2)["tools"]
    assert {t["name"] for t in tools} == {"read_editor", "open_file", "replace_buffer"}
    assert not call("open_file", {"path": "src/lib.rs"}, 3).get("isError")
    state = json.loads(call("read_editor", {}, 4)["content"][0]["text"])
    source = workspace / "src/lib.rs"
    assert state["text"] == source.read_text() and state["path"] == str(source)
    edit = {"path": str(source), "expected_text": state["text"], "text": "// model edit\n"}
    assert not call("replace_buffer", edit, 5).get("isError")
    after = json.loads(call("read_editor", {}, 6)["content"][0]["text"])
    assert after["text"] == edit["text"] and after["dirty"]
    assert source.read_text() == state["text"]
    assert call("replace_buffer", edit, 7)["isError"]
    assert call("open_file", {"path": "Cargo.toml"}, 8)["isError"]
    assert call("open_file", {"path": "../outside.txt"}, 9)["isError"]


def main(binary):
    with tempfile.TemporaryDirectory() as temp:
        base = Path(temp)
        workspace = base / "demo"
        (workspace / "src").mkdir(parents=True)
        (workspace / "Cargo.toml").write_text("[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n")
        (workspace / "src/lib.rs").write_text("// original\n")
        (base / "outside.txt").touch()
        env = dict(os.environ, XDG_RUNTIME_DIR=temp)
        env.pop("WAYLAND_DISPLAY", None)
        gui = subprocess.Popen([binary, "--share", workspace], env=env)
        try:
            deadline = time.monotonic() + 15
            while not (base / "cratewright-mcp.sock").exists():
                assert gui.poll() is None and time.monotonic() < deadline, "GUI startup failed"
                time.sleep(.05)
            with subprocess.Popen([binary, "--mcp"], env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, text=True) as client:
                try:
                    exercise(client, workspace)
                finally:
                    client.stdin.close()
                    try:
                        client.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        client.kill()
                        client.wait()
                        raise
            print("PASS: stdio client negotiated, listed tools, opened source, read and edited the live buffer, and preserved conflicting edits and disk contents.")
        finally:
            gui.terminate()
            gui.wait(timeout=5)


if __name__ == "__main__":
    main(str(Path(sys.argv[1]).resolve()))
