"""Run after cargo build -p rustium-browser. Uses a loopback-only HTTP fixture."""

import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

FILES = {
    "/": ("text/html", """
        <html><head><style>
        .ready { display:block; width:100%; max-width:180px; min-height:60px;
                 box-sizing:border-box; padding:4px 6px; background-color:#218743; }
        </style></head><body><div id="box"></div>
        <script type="module" src="/js/main.js"></script></body></html>
    """),
    "/js/main.js": ("text/javascript", """
        import { apply } from './actions.js';
        const box = document.querySelector('#box');
        box.addEventListener('click', async () => {
            const response = await fetch('/data');
            if (response.ok) apply(box, await response.json());
        });
        setTimeout(() => box.click(), 25);
    """),
    "/js/actions.js": ("text/javascript", """
        export function apply(node, data) { node.classList.add(data.style); }
    """),
    "/data": ("application/json", '{"style":"ready"}'),
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path not in FILES:
            self.send_error(404)
            return
        mime, data = FILES[self.path]
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.end_headers()
        self.wfile.write(data.encode())


with HTTPServer(("127.0.0.1", 0), Handler) as server, tempfile.TemporaryDirectory() as temp:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    out = Path(temp) / "render.ppm"
    subprocess.run([
        "target/debug/rustium-browser", "--wait-ms=1000", f"--out={out}",
        f"http://127.0.0.1:{server.server_port}/",
    ], check=True, timeout=20)
    server.shutdown()
    pixels = out.read_bytes().split(b"\n", 3)[3]
    count = pixels.count(bytes.fromhex("218743"))
    if count != 180 * 60:
        raise AssertionError(f"Expected 10800 green pixels after the callback, saw {count}")
