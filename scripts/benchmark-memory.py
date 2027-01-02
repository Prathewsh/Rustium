"""macOS GUI benchmark. Run after cargo build --release -p rustium-browser."""
import argparse
import ctypes
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import statistics
import subprocess
import tempfile
import threading
import time

# Darwin rusage_info_v2: UUID, seven counters, then ri_phys_footprint.
libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)


def descendants(root):
    ids = {root}
    rows = subprocess.check_output(["ps", "-axo", "pid=,ppid="], text=True)
    pairs = [tuple(map(int, line.split())) for line in rows.splitlines()]
    while True:
        children = {pid for pid, parent in pairs if parent in ids}
        if children <= ids:
            return ids
        ids.update(children)


def footprint(pid):
    usage = (ctypes.c_uint64 * 20)()
    if libproc.proc_pid_rusage(pid, 2, ctypes.byref(usage)):
        raise OSError(ctypes.get_errno(), f"Cannot sample pid {pid}")
    return usage[9] / 1048576


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/":
            data = """<!doctype html><html><head><style>
              body {margin:8px} p {display:block; height:20px; color:#164070}
            </style></head><body><div id="count">0</div>"""
            data += '<img src="/tile.svg">' * 20
            data += "<p>Example content for the memory workload.</p>" * 150
            data += """<script>
              let n = 0;
              const timer = setInterval(() => {
                document.getElementById('count').textContent = String(++n);
                if(n === 30) { clearInterval(timer); fetch('/ready'); }
              }, 50);
            </script></body></html>"""
            kind = "text/html"
        elif self.path == "/tile.svg":
            kind = "image/svg+xml"
            data = '<svg xmlns="http://www.w3.org/2000/svg" width="256" height="128"><rect width="256" height="128" fill="#315486"/></svg>'
            self.server.image.set()
        else:
            if self.path == "/ready":
                self.server.ready.set()
            kind, data = "text/plain", "ok"
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data.encode())


def measure(name, command, scan):
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as site:
        site.ready = threading.Event()
        site.image = threading.Event()
        threading.Thread(target=site.serve_forever, daemon=True).start()
        args = [part.replace("{profile}", tmp) for part in command]
        args.append(f"http://127.0.0.1:{site.server_port}/")
        child = subprocess.Popen(args, cwd=tmp, stderr=subprocess.DEVNULL)
        try:
            if not site.ready.wait(15) or not site.image.is_set():
                raise RuntimeError(f"{name} did not complete the workload, exit={child.poll()}")
            time.sleep(1)
            samples = []
            for _ in range(9):
                if child.poll() is not None:
                    raise RuntimeError(f"{name} exited")
                pids = descendants(child.pid)
                try:
                    samples.append(sum(footprint(pid) for pid in pids))
                except ProcessLookupError:
                    continue
                time.sleep(0.25)
            if len(samples) < 5:
                raise RuntimeError("Too few complete process-tree samples")
            result = statistics.median(samples)
            print(f"{name}: {result:.1f} MiB median physical footprint, "
                  f"{min(samples):.1f}–{max(samples):.1f} MiB, {len(pids)} processes", flush=True)
            if scan:
                for pid in sorted(pids):
                    report = subprocess.run(["leaks", "-quiet", str(pid)], text=True,
                                            capture_output=True, timeout=60)
                    lines = [line for line in report.stdout.splitlines() if "leaked" in line]
                    print(f"leaks pid {pid}, exit {report.returncode}:",
                          lines or (report.stderr + report.stdout)[-600:], flush=True)
            return result
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
            site.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--rustium", type=Path, default=Path("target/release/rustium-browser"))
    parser.add_argument("--chromium", type=Path)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--diagnostic", type=Path)
    parser.add_argument("--leaks", action="store_true")
    args = parser.parse_args()
    chrome = args.chromium or next((Path.home() / "Library/Caches/ms-playwright").glob(
        "chromium-*/chrome-mac-*/*.app/Contents/MacOS/Google Chrome for Testing"))
    flags = ["--gui", "--width=1024", "--height=768"]
    if args.before:
        measure("Before", [str(args.before.resolve()), *flags], False)
    if args.diagnostic:
        measure("Diagnostic", [str(args.diagnostic.resolve()), *flags], True)
    rust = measure("Rustium", [str(args.rustium.resolve()), *flags], args.leaks)
    other = measure(chrome.name, [str(chrome.resolve()), "--user-data-dir={profile}",
                    "--no-first-run", "--no-default-browser-check", "--disable-background-networking",
                    "--window-size=1024,768"], False)
    print(f"Rustium relative to Chromium on this workload: {100 * (rust / other - 1):+.1f}%")
