"""Exercise Rustium's document IPC and sample the renderer with macOS leaks."""
import json
import struct
import subprocess
import sys
from pathlib import Path

binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/rustium-browser")
renderer = subprocess.Popen([str(binary), "--type=renderer", "--document-ipc"],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)


def send(message):
    data = json.dumps(message).encode()
    renderer.stdin.write(struct.pack("<Q", len(data)) + data)
    renderer.stdin.flush()
    length, = struct.unpack("<Q", renderer.stdout.read(8))
    reply = json.loads(renderer.stdout.read(length))["Update"]
    if reply["errors"]:
        raise RuntimeError(reply["errors"])
    return reply


def scan(step):
    send("Collect")
    result = subprocess.run(["leaks", "-quiet", str(renderer.pid)], timeout=30,
                            capture_output=True, text=True)
    print(f"After {step} updates: {result.stdout.strip()[:1200]}", flush=True)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr)
    return result.returncode


failed = 0
try:
    elem = {"Element": {"tag_name": "div", "attributes": {"id": "count"}}}
    root = {"data": "Document", "children": [{"data": elem, "children": []}]}
    script = """let n = 0;
        setInterval(() => {
            document.getElementById('count').textContent = String(++n);
        }, 0);"""
    send(dict(dom=root, scripts=[script], extensions=[], modules=[], width=1024, height=768))
    failed |= scan(0)
    for step in range(1, 1001):
        dom = send("Tick")["dom"]
        text = dom["children"][0]["children"][0]["data"]["Text"]
        if text != str(step):
            raise AssertionError(f"Unexpected DOM at step {step}")
        if step in (30, 300, 1000):
            failed |= scan(step)
finally:
    renderer.stdin.close()
    try:
        code = renderer.wait(timeout=5)
    except subprocess.TimeoutExpired:
        renderer.kill()
        renderer.wait()
        raise
    if code:
        raise RuntimeError(f"Renderer exited with {code}")
sys.exit(failed)
