# Memory management and leak checks

Rustium releases inactive tab pixel buffers, shares repeated images within a display list, and collects temporary JavaScript objects after activity subsides. Each document caches up to 256 resource entries and 8 MiB of resource data and keys. Decoded pixels, the DOM, and JavaScript memory are outside that budget.

## macOS scan results

Apple’s `leaks` tool reported zero leaks in the diagnostic browser and renderer. The [renderer stress test](../scripts/test-renderer-memory.py) also reported zero at startup and after 30, 300, and 1,000 updates. In the regular release, the GUI scan flagged four renderer allocations totaling 320 bytes. The two builds represent JavaScript references differently, so these results do not prove that every allocation is reclaimed.

## Reproduce the checks

Run the commands from the repository root with Python 3 and macOS developer tools. The final command also requires a [Chromium build](benchmarks.md).

Build the leak-check variant first and save it separately. Its Boa values use ordinary pointers so Apple's heap scanner can follow them. The regular release uses smaller NaN-boxed values, which can appear unreachable in native scans.

```bash
cargo build --release -p rustium-browser -p rustium-v8 --features rustium-v8/leak-check
cp target/release/rustium-browser target/release/rustium-leak-check
cargo build --release -p rustium-browser
python3 scripts/test-renderer-memory.py target/release/rustium-leak-check
python3 scripts/benchmark-memory.py --diagnostic target/release/rustium-leak-check --leaks
```

The `--diagnostic` option scans the saved diagnostic build. The `--leaks` option also scans the regular release. See the [benchmark guide](benchmarks.md) for the workload and browser selection options.

[Back to Rustium](../README.md)
