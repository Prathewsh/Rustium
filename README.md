# Rustium

Experimental browser engine written in Rust, structured after [Chromium's](https://github.com/chromium/chromium) architecture.

## Architecture

| Crate            | Chromium Equivalent  | Description                                                                                                                                                                                                                                               |
| ---------------- | -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/base`    | `base/`              | `CommandLine` flag parsing, `logging`, `Id`                                                                                                                                                                                                               |
| `crates/url`     | `url/`               | `Gurl` parser, component accessors, relative URL resolution                                                                                                                                                                                               |
| `crates/net`     | `net/url_request/`   | HTTP/1.1 (`std::net::TcpStream`), chunked decoding, `CookieJar`, redirect handling, and HTTPS/HTTP2 via `reqwest` + `rustls`                                                                                                                              |
| `crates/blink`   | `third_party/blink/` | DOM tree (`find_by_tag`, `find_by_id`), HTML parser, CSS parser, specificity cascade, block + basic `flex` layout, `fontdue` system font rendering (with 5x7 bitmap fallback), PNG/JPEG/WebP (`image`) + SVG (`resvg`) decoding, and display-list painter |
| `crates/v8`      | `v8/`                | Minimal JavaScript `Runtime` (`let`, variables, arithmetic, strings, booleans, `===`)                                                                                                                                                                     |
| `crates/cc`      | `cc/`                | `Layer`, `LayerTree`, and `Compositor` (supports `SolidColor` and `DrawText` commands)                                                                                                                                                                    |
| `crates/content` | `content/`           | `common/` IPC (`mpsc`), `renderer/` (thread + `--type=renderer` stdio mode with `sandbox_init` / `PR_SET_NO_NEW_PRIVS`), DOM bindings (`document.getElementById(...).textContent`, `console.log(...)`), and `browser/` (`RenderProcessHost`)              |
| `crates/browser` | `chrome/`            | CLI shell with headless `.ppm` output and `--gui` window (`winit` + `wgpu`) featuring tabs and interactive address bar input                                                                                                                              |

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

Renderer child-process mode:

```bash
cargo run -p rustium-browser -- --type=renderer
```

### Flags

- `--gui` — open a native window (`winit` + `wgpu`) with an address bar strip
- `--css=<path>` — load a stylesheet file (defaults to basic block rules)
- `--out=<path.ppm>` — write the composited framebuffer as a `P6` PPM image
- `--width=<px>` — viewport width (default `800`)
- `--height=<px>` — viewport height (default `600`)
- `--type=renderer` — run in sandboxed stdio renderer child-process mode

### Keyboard Shortcuts (`--gui`)

- Type + `Backspace` — edit address bar
- `Enter` — navigate active tab
- `Ctrl/Cmd+T` — open new tab
- `Ctrl/Cmd+Tab` — switch tab

## Current Limitations

- Layout supports block and basic flex-row boxes (no full inline flow, grid, or positioning)
- JavaScript runtime supports basic expressions and `document.getElementById("...").textContent` / `console.log(...)`
- Linux `--type=renderer` sets `PR_SET_NO_NEW_PRIVS` (full `seccomp-bpf` filter pending); macOS uses `sandbox_init`
- `<img src="...">` currently decodes local file paths into `DisplayCommand::DrawImage` (remote image fetching pending)
