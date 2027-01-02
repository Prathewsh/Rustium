# Build and test Rustium

Run these commands from the repository root with Rust 1.95 or newer.

## Workspace checks

```bash
cargo check --workspace
cargo test --workspace
```

## Page runtime test

The [page runtime test](../scripts/test-page-runtime.py) uses Python 3 and a temporary local HTTP server. It loads an ES module and a relative import, triggers a delayed click, fetches JSON, and checks the resulting pixels in a snapshot.

```bash
cargo build -p rustium-browser
python3 scripts/test-page-runtime.py
```

For macOS performance testing, see the [memory benchmark](benchmarks.md) and [leak checks](memory.md).

[Back to Rustium](../README.md)
