<p align="center">
  <img src="docs/logo.png" alt="Rustium logo" width="96" />
</p>

<h1 align="center">Rustium</h1>

<p align="center">
  Experimental browser engine written in Rust, structured after <a href="https://github.com/chromium/chromium">Chromium's</a> architecture.
</p>

![Rustium browser screenshot](docs/screenshot.png)

## Architecture

| Crate            | Chromium Equivalent  | Description                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| ---------------- | -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/base`    | `base/`              | `CommandLine` flag parsing, `logging`, `Id`                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `crates/url`     | `url/`               | `Gurl` parser, component accessors, relative URL resolution                                                                                                                                                                                                                                                                                                                                                                                                   |
| `crates/net`     | `net/url_request/`   | HTTP/1.1 (`std::net::TcpStream`), chunked decoding, `CookieJar`, redirect handling, and HTTPS/HTTP2 via `reqwest` + `rustls`                                                                                                                                                                                                                                                                                                                                  |
| `crates/blink`   | `third_party/blink/` | DOM tree (`find_by_tag`, `find_by_id`), HTML parser (raw `<script>`/`<style>`, entity decoding), CSS parser (comments/`@`-rule skipping, 3/6-digit hex, named colors, inline `style="..."`), specificity cascade, block + basic `flex` + inline flow layout, link hit-testing, `fontdue` system font rendering (with 5x7 bitmap fallback), PNG/JPEG/WebP (`image`) + SVG (`resvg`) decoding, and display-list painter (`DrawImage`, `DrawText`, `SolidColor`) |
| `crates/v8`      | `v8/`                | Minimal JavaScript `Runtime` (`let`, variables, arithmetic, strings, booleans, `===`)                                                                                                                                                                                                                                                                                                                                                                         |
| `crates/cc`      | `cc/`                | `Layer`, `LayerTree`, and `Compositor` (`SolidColor`, `DrawText`, `DrawImage`)                                                                                                                                                                                                                                                                                                                                                                                |
| `crates/content` | `content/`           | `common/` IPC (`mpsc`), `renderer/` (thread + `--type=renderer` stdio mode with `sandbox_init` on macOS / `PR_SET_NO_NEW_PRIVS` on Linux), DOM bindings (`document.getElementById(...).textContent`, `console.log(...)`), and `browser/` (`RenderProcessHost`)                                                                                                                                                                                                |
| `crates/browser` | `chrome/`            | Chrome-style GUI (`winit` + `wgpu`) with default `Rustium` New Tab page, rounded tabs with close/hover/favicon dots, SVG back/forward/reload icons, per-tab history, interactive omnibox (blinking cursor, drag selection, URL normalization, HTTPS dot), clickable `<a>` links, remote `<img>` fetching, scroll support, cached chrome rendering, and headless `.ppm` output                                                                                 |

## Prerequisites

- Rust toolchain (2021 edition)

## Build & Test

```bash
cargo check --workspace
cargo test --workspace
```

## Usage

Open the default `Rustium` New Tab page (`winit` + `wgpu`, release recommended for smooth scaling):

```bash
cargo run --release -p rustium-browser
```

Open a URL directly in the GUI:

```bash
cargo run --release -p rustium-browser -- --gui https://example.com
```

Headless (logs committed frame info and optionally writes a binary PPM image):

```bash
cargo run -p rustium-browser -- --out=page.ppm https://example.com
```

Local HTML file with custom CSS and viewport:

```bash
cargo run --release -p rustium-browser -- --gui --css=style.css --width=1024 --height=768 index.html
```

Renderer child-process mode:

```bash
cargo run -p rustium-browser -- --type=renderer
```

### Flags

- `--gui` — open a native window (`winit` + `wgpu`)
- `--css=<path>` — load a stylesheet file (in addition to extracted `<style>` tags and default user-agent rules)
- `--out=<path.ppm>` — write the composited framebuffer as a `P6` PPM image
- `--width=<px>` — viewport width (default `800`)
- `--height=<px>` — viewport height (default `600`)
- `--type=renderer` — run in sandboxed stdio renderer child-process mode

### Controls (`--gui`)

- Click omnibox, type URL or search query, press `Enter` to navigate
- Drag inside omnibox to select text; `Cmd/Ctrl+A` selects all; `Backspace` deletes
- Click `<` / `>` / reload icon for Back / Forward / Reload
- Click `+` or press `Ctrl/Cmd+T` to open a new `Rustium` tab; click `x` to close; `Ctrl/Cmd+Tab` to switch
- Click blue `<a>` links on a page to navigate; scroll with mouse wheel

## Current Limitations

- Layout supports block, basic flex-row, and simple inline wrapping (no full CSS Grid, positioning, or tables)
- JavaScript runtime supports basic expressions and `document.getElementById("...").textContent` / `console.log(...)` (no full ECMAScript/DOM APIs)
- Linux `--type=renderer` sets `PR_SET_NO_NEW_PRIVS` (full `seccomp-bpf` filter pending); macOS uses `sandbox_init`
- Complex modern web apps (e.g. full `google.com`) render as simplified HTML/text/links rather than pixel-identical Chromium output
