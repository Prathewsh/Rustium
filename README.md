<p align="center">
  <img src="docs/logo.png" alt="Rustium logo" width="96" />
</p>

<h1 align="center">Rustium</h1>

<p align="center">
  Experimental browser engine written in Rust, structured after <a href="https://github.com/chromium/chromium">Chromium's</a> architecture.
</p>

![Rustium browser screenshot](docs/screenshot.png)

Rustium parses HTML, computes styles, lays out pages, and paints them with its own Rust renderer. [Boa](https://github.com/boa-dev/boa) runs JavaScript. The crate names follow Chromium’s architecture, and the implementation is experimental. Sites that depend on complete browser APIs may render partially or fail to respond.

## Quick start

Use Rust 1.95 or newer and a desktop graphics environment. Run these commands from the repository root.

```bash
# Open a new tab
cargo run --release -p rustium-browser

# Open a website
cargo run --release -p rustium-browser -- --gui https://example.com
```

On macOS, build and open a Finder-launchable app with the [bundle script](scripts/bundle-macos.sh).

```bash
bash scripts/bundle-macos.sh
open target/macos/Rustium.app
```

## Browser support

| Area | Current behavior |
| --- | --- |
| Browsing | Native tabs, back and forward navigation, reload, bookmarks, history, session restoration, and high-density rendering with `winit` and `wgpu` |
| HTML and CSS | Linked and embedded stylesheets, inline styles, `!important`, multi-value spacing, border-box sizing, and block min/max sizes |
| Layout | Block, inline, flex, explicit grid columns, table column spans, and relative and absolute positioning |
| Responsive pages | Width, height, and orientation media queries plus `vw`, `vh`, `vmin`, and `vmax`. Resizing recomputes layout and clickable regions. |
| JavaScript | A persistent realm per scripted page, classic scripts, inline modules, same-origin HTTP(S) modules with relative imports, promises, timers, and animation frame callbacks |
| DOM and events | Simple tag, ID, and class queries. Scripts can update text, attributes, classes, and inline styles. Startup, click, keyboard, and resize handlers can trigger repaints. Clicks bubble and can cancel link navigation. |
| Fetch | Same-origin HTTP(S) GET requests with `response.text()` and `response.json()`. Responses are limited to 2 MiB. Requests omit credentials and reject redirects, custom headers, and cross-origin URLs. |

The browser handles network requests outside the renderer sandbox. Scripted pages run in subprocesses with a three-second reply deadline. If a renderer stops responding, the browser can keep displaying the last committed page. macOS uses Seatbelt and Linux uses a seccomp-BPF syscall allowlist.

### Controls

| Action | Shortcut or control |
| --- | --- |
| Navigate or search | Click the address bar, type, and press `Enter` |
| Edit the address | Drag to select, use `Cmd/Ctrl+A` to select all, or press `Backspace` to delete |
| Open or close a tab | `Cmd/Ctrl+T` or `+` to open, `Cmd/Ctrl+W` or the tab’s close button to close |
| Switch tabs | `Cmd/Ctrl+Tab` or click a tab |
| Navigate history | Use the Back, Forward, and Reload buttons |

## Local pages and snapshots

Open a local file with an additional stylesheet and a custom window size.

```bash
cargo run --release -p rustium-browser -- --gui --css=style.css --width=1024 --height=768 index.html
```

Save a binary PPM image after allowing one second for asynchronous page updates.

```bash
cargo run --release -p rustium-browser -- --out=page.ppm --wait-ms=1000 https://example.com
```

With a URL or file argument, use `--gui` to open a window, `--out` to save a snapshot, or both. Without a target, Rustium opens a new tab by default.

| Option | Effect |
| --- | --- |
| `--gui` | Open the native browser window |
| `--out=<path.ppm>` | Write a binary P6 PPM image |
| `--wait-ms=<ms>` | Wait for callbacks before capturing a page. The default is no extra wait. |
| `--width=<px>`, `--height=<px>` | Set the initial size, defaulting to 800 × 600. Browser controls occupy part of the height. |
| `--css=<path>` | Load an additional stylesheet |
| `--extension=<path>` | Load a CRX3 package or unpacked extension directory for this run |
| `--type=renderer` | Run the standalone renderer for line-delimited HTML on standard input |

## Extensions

```bash
cargo run -p rustium-browser -- --gui --extension=./extension.crx https://example.com
```

Use a local package path or a directory containing `manifest.json`. Rustium verifies the CRX3 developer signature before loading any resources and shows verified Web Store publisher signatures in `rustium://extensions`. The browser reads declared resources directly from the package.

Rustium applies matching content stylesheets to HTTP and HTTPS pages and runs supported content scripts in a separate JavaScript realm. Page and extension scripts share the document through Rustium's DOM bindings.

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

## Build and test

```bash
cargo check --workspace
cargo test --workspace
```

The [page runtime test](scripts/test-page-runtime.py) uses Python 3 and a temporary local HTTP server. It loads an ES module and a relative import, triggers a delayed click, fetches JSON, and checks the resulting pixels in a snapshot.

```bash
cargo build -p rustium-browser
python3 scripts/test-page-runtime.py
```

## Memory usage on macOS

Rustium releases inactive tab pixel buffers, shares repeated images within a display list, and collects temporary JavaScript objects after activity subsides. Each document caches up to 256 resource entries and 8 MiB of resource data and keys. Decoded pixels, the DOM, and JavaScript memory are outside that budget.

### Local benchmark

In one macOS run on January 2, 2027, the release build used **35.9% less memory than Chrome for Testing** on the same local page.

| Browser | Processes | Median physical footprint |
| --- | ---: | ---: |
| Rustium release | 2 | 203.6 MiB |
| Chrome for Testing | 9 | 317.5 MiB |

The [benchmark](scripts/benchmark-memory.py) requests a 1024 × 768 window and serves a page with 150 paragraphs and 20 copies of one SVG. After 30 timer-driven DOM updates, it samples each browser’s process tree nine times. This single-page result does not predict memory use across other sites or tab counts.

### Leak checks

Apple’s `leaks` tool reported zero leaks in the diagnostic browser and renderer. The [renderer stress test](scripts/test-renderer-memory.py) also reported zero at startup and after 30, 300, and 1,000 updates. In the regular release, the GUI scan flagged four renderer allocations totaling 320 bytes. The two builds represent JavaScript references differently, so these results do not prove that every allocation is reclaimed.

Build the leak-check variant first and save it separately. Its Boa values use ordinary pointers so Apple's heap scanner can follow them. The regular release uses smaller NaN-boxed values, which can appear unreachable in native scans.

```bash
cargo build --release -p rustium-browser -p rustium-v8 --features rustium-v8/leak-check
cp target/release/rustium-browser target/release/rustium-leak-check
cargo build --release -p rustium-browser
python3 scripts/test-renderer-memory.py target/release/rustium-leak-check
python3 scripts/benchmark-memory.py --diagnostic target/release/rustium-leak-check
```

The scripts require Python 3 and macOS developer tools. The benchmark uses Playwright’s installed Chrome for Testing by default. Pass `--chromium /path/to/executable` to select another Chromium build. Add `--leaks` to scan the regular release as well.

## Roadmap

- Expand layout coverage with media query range syntax, grid auto-placement and spans, intrinsic table sizing, and fixed and sticky positioning.
- Expand Web Platform support with DOM construction, form controls, capture-phase events, import maps, CORS, streamed responses and additional HTTP methods.
- Add Manifest V3 extension service workers, `chrome.*` APIs, and Chrome Web Store installation and updates.
- Validate the seccomp policy on native Linux test runners and add a Windows renderer sandbox.
- Add browser conformance and rendering regression coverage for modern websites.
