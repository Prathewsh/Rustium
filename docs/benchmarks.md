# Memory benchmark on macOS

## Results and workload

In one macOS run on January 2, 2027, the release build used **35.9% less memory than Chrome for Testing** on the same local page.

| Browser | Processes | Median physical footprint |
| --- | ---: | ---: |
| Rustium release | 2 | 203.6 MiB |
| Chrome for Testing | 9 | 317.5 MiB |

The [benchmark](../scripts/benchmark-memory.py) requests a 1024 × 768 window and serves a page with 150 paragraphs and 20 copies of one SVG. After 30 timer-driven DOM updates, it samples each browser’s process tree nine times. This single-page result does not predict memory use across other sites or tab counts.

## Reproduce the comparison

Run these commands from the repository root with Python 3, macOS developer tools, and a Chromium build installed.

```bash
cargo build --release -p rustium-browser
python3 scripts/benchmark-memory.py
```

The benchmark uses Playwright’s installed Chrome for Testing by default. Pass `--chromium /path/to/executable` to select another Chromium build. Use `--before /path/to/older/rustium-browser` to include a previous release in the same run.

For heap scans and the diagnostic build, see [memory management and leak checks](memory.md).

[Back to Rustium](../README.md)
