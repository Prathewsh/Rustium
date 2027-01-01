<p align="center">
  <img src="docs/logo.png" alt="Rustium logo" width="96" />
</p>

<h1 align="center">Rustium</h1>

<p align="center">
  Experimental browser engine written in Rust, structured after <a href="https://github.com/chromium/chromium">Chromium's</a> architecture.
</p>

![Rustium browser screenshot](docs/screenshot.png)

## What Rustium can do

- Browse HTTP and HTTPS pages in a native tabbed window, or render a page to a PPM file.
- Apply linked stylesheets, author and extension styles, and inline declarations. Lay out block, inline, and flex content, explicit grid columns, tables with column spans, and relative or absolute positioning.
- Execute classic inline and external JavaScript through Boa. Page scripts can find elements, read and update text and attributes, and change what Rustium paints.
- Run document scripts in a renderer subprocess on macOS and Linux. The browser sets a deadline for each script pass and can still render the original document if the subprocess fails.
- Render page text and browser controls at the display's pixel density, use 16-point tab favicons, and build a macOS app bundle with the Rustium logo.

## Architecture

| Crate | Chromium counterpart | Role |
| --- | --- | --- |
| `crates/base` | `base/` | Command-line parsing, logs, and IDs |
| `crates/url` | `url/` | URL parsing, canonicalization, and relative resolution |
| `crates/net` | `net/` | HTTP/HTTPS, redirects, cookies, and HTTP/2 |
| `crates/blink` | `third_party/blink/` | HTML, DOM, CSS, layout, image decoding, and painting |
| `crates/v8` | `v8/` | JavaScript runtime backed by the Rust Boa engine |
| `crates/cc` | `cc/` | Display-list compositing at device scale |
| `crates/content` | `content/` | Browser/renderer IPC, DOM bindings, CRX3 loading, and renderer isolation |
| `crates/browser` | `chrome/` | Native browser window, tabs, address bar, navigation, and headless output |

## Prerequisites

- Rust 1.95 or newer
- A desktop graphics environment for the GUI
- macOS system tools for building the Finder-launchable bundle

## Build & Test

```bash
cargo check --workspace
cargo test --workspace
```

## Usage

On macOS, build the Finder-launchable app with the icon from `docs/logo.png`:

```bash
bash scripts/bundle-macos.sh
open target/macos/Rustium.app
```

Open the default `Rustium` New Tab page (`winit` + `wgpu`, release recommended for smooth scaling):

```bash
cargo run --release -p rustium-browser
```

Open a URL directly in the GUI:

```bash
cargo run --release -p rustium-browser -- --gui https://example.com
```

Render a page to a binary PPM image:

```bash
cargo run -p rustium-browser -- --out=page.ppm https://example.com
```

Local HTML file with custom CSS and viewport:

```bash
cargo run --release -p rustium-browser -- --gui --css=style.css --width=1024 --height=768 index.html
```

Renderer child-process mode for line-delimited HTML over standard input:

```bash
cargo run -p rustium-browser -- --type=renderer
```

### Flags

- `--gui` — open a native window (`winit` + `wgpu`)
- `--css=<path>` — load a stylesheet file (in addition to extracted `<style>` tags and default user-agent rules)
- `--out=<path.ppm>` — write the composited framebuffer as a `P6` PPM image
- `--width=<px>` — viewport width (default `800`)
- `--height=<px>` — viewport height (default `600`)
- `--type=renderer` — run the stdio renderer. macOS uses Seatbelt and Linux uses a seccomp-BPF syscall allowlist.
- `--extension=<path>` — load a local CRX3 package or unpacked extension directory for this run

### Controls (`--gui`)

- Click omnibox, type URL or search query, press `Enter` to navigate
- Drag inside omnibox to select text; `Cmd/Ctrl+A` selects all; `Backspace` deletes
- Click `<` / `>` / reload icon for Back / Forward / Reload
- Click `+` or press `Ctrl/Cmd+T` to open a new `Rustium` tab; click `x` to close; `Ctrl/Cmd+Tab` to switch
- Click blue `<a>` links on a page to navigate; scroll with mouse wheel

## Extensions

```bash
cargo run -p rustium-browser -- --gui --extension=./extension.crx https://example.com
```

Use a local package path or a directory containing `manifest.json`. Rustium verifies the CRX3 developer signature before loading any resources and shows verified Web Store publisher signatures in `rustium://extensions`. The browser reads declared resources directly from the package.

Rustium applies matching content stylesheets to HTTP and HTTPS pages and runs supported content scripts in a separate JavaScript realm. Page and extension scripts share the document through Rustium's DOM bindings.

## Roadmap

- Expand layout coverage with responsive media queries, grid auto-placement and spans, intrinsic table sizing, and fixed and sticky positioning.
- Expand Web Platform support with ES module loading, broader DOM and event APIs, forms, networking APIs, and asynchronous page updates.
- Add Manifest V3 extension service workers, `chrome.*` APIs, and Chrome Web Store installation and updates.
- Validate the seccomp policy on native Linux test runners and add a Windows renderer sandbox.
- Add browser conformance and rendering regression coverage for modern websites.
