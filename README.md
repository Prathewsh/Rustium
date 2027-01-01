# Rustium

Experimental browser engine written in Rust, structured after [Chromium's](https://github.com/chromium/chromium) architecture.

## Architecture

| Crate            | Chromium Equivalent  | Description                                                                                                                    |
| ---------------- | -------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `crates/base`    | `base/`              | `CommandLine` flag parsing, `logging`, `Id`                                                                                    |
| `crates/url`     | `url/`               | `Gurl` parser, component accessors, relative URL resolution                                                                    |
| `crates/net`     | `net/url_request/`   | HTTP/1.1 (`std::net::TcpStream`), chunked decoding, `CookieJar`, redirect handling, and HTTPS/HTTP2 via `reqwest` + `rustls`   |
| `crates/blink`   | `third_party/blink/` | DOM tree, HTML parser, CSS parser, specificity cascade, block layout, 5x7 bitmap font, and display-list painter                |
| `crates/v8`      | `v8/`                | Minimal JavaScript `Runtime` (`let`, variables, arithmetic, strings, booleans, `===`)                                          |
| `crates/cc`      | `cc/`                | `Layer`, `LayerTree`, and `Compositor`                                                                                         |
| `crates/content` | `content/`           | `common/` IPC (`mpsc`), `renderer/` thread (HTML/CSS/layout + `<script>` + DOM bindings), and `browser/` (`RenderProcessHost`) |
| `crates/browser` | `chrome/`            | CLI shell with headless `.ppm` output and `--gui` window via `winit` + `wgpu`                                                  |

## Prerequisites

- Rust toolchain (2021 edition)

## Build & Test

```bash
cargo check --workspace
cargo test --workspace
```

## Usage

Headless (logs committed frame info and optionally writes a binary PPM image):

```bash
cargo run -p rustium-browser -- --out=page.ppm https://example.com
```

Native window (`winit` + `wgpu`):

```bash
cargo run -p rustium-browser -- --gui https://example.com
```

Local HTML file with custom CSS and viewport:

```bash
cargo run -p rustium-browser -- --gui --css=style.css --width=1024 --height=768 index.html
```

### Flags

- `--gui` — open a native window (`winit` + `wgpu`) with an address bar strip
- `--css=<path>` — load a stylesheet file (defaults to basic block rules)
- `--out=<path.ppm>` — write the composited framebuffer as a `P6` PPM image
- `--width=<px>` — viewport width (default `800`)
- `--height=<px>` — viewport height (default `600`)

## Current Limitations

- Text rendering uses a built-in 5x7 uppercase ASCII bitmap font (no system font shaping yet)
- Layout supports block boxes only (no inline flow, flexbox, grid, or positioning)
- JavaScript runtime supports basic expressions and `document.getElementById("...").textContent` / `console.log(...)`
- Browser/renderer separation uses threads over `mpsc` rather than OS-sandboxed processes
- No image decoding (PNG/JPEG/WebP/SVG), tabs, or interactive address bar input yet
