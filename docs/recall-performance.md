# Local memory performance on Windows

December 30, 2026. Synthetic MCP calls on a Ryzen 7 9800X3D, Windows x64, Node 24.20.0, Blood 0.0.23 with generic CPU release settings and Rust 1.100.1 release builds. Other work was running on this PC. The baseline is Bloody Tools commit `632fb0b`. The intervening documentation commit did not change the memory server.

## Existing Blood tools

Each cell shows the median of five run medians in milliseconds, followed by the range of those medians. P95 uses pooled calls. Each round runs both binaries, reversing the order between rounds. Lower is faster.

| Operation | Before, ms | After, ms | Before / after p95, ms |
|---|---:|---:|---:|
| First open | 12.96 (12.02–15.83) | 12.28 (10.78–15.17) | 15.83 / 15.17 |
| Repeated open | 7.42 (6.88–7.92) | 1.65 (1.62–2.50) | 8.86 / 2.90 |
| First matching entity, limit 1 | 7.40 (6.91–7.64) | 1.70 (1.60–2.32) | 8.40 / 2.73 |
| Matching observation near end | 9.74 (9.12–10.04) | 3.92 (3.71–6.55) | 13.25 / 7.22 |
| Search miss | 9.54 (8.98–9.88) | 3.80 (3.71–7.04) | 12.99 / 7.57 |
| Add observation, lock and save | 24.07 (22.25–24.68) | 14.47 (12.87–16.69) | 30.05 / 32.08 |

Repeated opens were 4.49 times as fast. Median writes were 1.66 times as fast. The first-open ranges overlap. Write p95 grew by about 2 ms in this sample of 40 writes per side. The first write after a read still parses the full file. Locks, flushes and atomic replacement remain on the write path.

### Repeat after review

After removing redundant copies in bulk reads and improving client diagnostics, a second five-round run used the same fixture and the final Blood build. Median opens were 5.71 times as fast and writes were 1.67 times as fast. The PC had a different background load. Both builds ran faster. Write p95 moved in the opposite direction, so a consistent tail-latency benefit remains unproven.

| Operation | Before, ms | After, ms | Before / after p95, ms |
|---|---:|---:|---:|
| First open | 10.15 (9.37–10.69) | 9.62 (8.82–11.43) | 10.69 / 11.43 |
| Repeated open | 6.13 (6.08–6.17) | 1.07 (1.03–1.17) | 7.32 / 1.30 |
| First matching entity, limit 1 | 6.05 (6.03–6.11) | 1.03 (1.01–1.09) | 6.92 / 1.20 |
| Matching observation near end | 8.18 (8.04–8.35) | 3.17 (3.15–3.28) | 9.49 / 3.78 |
| Search miss | 8.12 (8.06–8.32) | 3.26 (3.14–3.31) | 9.61 / 3.74 |
| Add observation, lock and save | 18.68 (18.20–20.32) | 11.17 (10.55–11.58) | 24.43 / 21.90 |

### Method and RAM cost

The fixture has 10,910 entities in 5,242,946 bytes. Each process handles one first open, 12 calls per warm read case and eight unique writes. The client times a single request through receipt and JSON decoding. It checks all returned entities and compares the whole saved graph to the expected data. Each run starts with a fresh file and server. The upper middle sample is the median for even counts. Timings exclude startup, initialization, setup and validation of the final file.

A separate diagnostic alternated five runs of 32 repeated calls per operation. Reading process CPU time and Windows private bytes after each group showed the cost of keeping the parsed snapshot. For 32 opens, median process CPU dropped from 203 to 47 ms. Private memory after reads rose from 4.76 MiB (4.49–4.77) to 15.93 MiB (15.93–16.11). After writes it rose from 4.38 MiB (4.36–4.38) to 22.47 MiB (22.46–22.48). Each warm call still reads and compares all bytes. Searches still scan fields. Switching between reads and writes, another writer changing the file, or eviction of the server reduces the benefit.

## Optional Rust recall

This separate experiment asks for a unique tag near the end of the same fixture. The Rust tools search words and return the matching fact. Blood searches substrings and returns the full matching entity, including an unrelated long observation. These are different response contracts. The native database contains 10,910 short claims with the long observation as an attached original. The legacy path builds an in-memory index of the original JSONL observations. Native ingestion happens before timing. Each of five runs starts a fresh server, then issues one first lookup and 12 warm lookups with different tags.

| Path | First lookup, ms | Warm lookup, ms | Warm p95, ms | Median text bytes |
|---|---:|---:|---:|---:|
| Updated Blood search | 8.85 (7.93–12.46) | 3.29 (3.13–3.74) | 4.21 | 566 |
| Rust with JSONL only | 56.47 (48.47–67.10) | 2.31 (2.28–2.54) | 3.24 | 97 |
| Rust with indexed native notes | 0.50 (0.46–0.63) | 0.21 (0.16–0.28) | 0.32 | 38 |

For native notes, each run also stores eight unique originals of about 6 KiB and checks exact expansion. Median write time was 2.12 ms (2.12–2.18, p95 7.68). Median expansion was 0.15 ms (0.13–0.20, p95 0.29). These writes use SQLite WAL with full synchronization. The indexing and compression work happens at write time. The measurements exclude any time an agent spends summarizing a note. Text bytes measure the MCP text field only. No model token count or recall accuracy on real projects was measured.

### Repeat after the index and startup fixes

Five more runs used the revised server with the same workload. Native warm recall took 0.197 ms (0.178–0.242, p95 0.339). The first JSONL lookup took 53.10 ms (52.03–57.84) and warm JSONL recall took 2.30 ms (2.27–2.70, p95 3.08). The text sizes were unchanged. Expansion took 0.134 ms (0.132–0.147, p95 0.346).

The median native write took 2.16 ms (2.08–2.18). P95 reached 19.15 ms over 40 writes, up from 7.68 ms in the earlier run. The timing data alone cannot distinguish disk synchronization delays from other background activity. The fixture inserts unique notes and does not measure upgrades or repeated slot replacement.

## Reproduce

Build both Blood versions with the same compiler and options from [the build guide](build.md). Keep each binary under its own path. Build [Bloody Tools Recall](https://github.com/wells1225/bloody-tools/blob/v0.7.0/tools/recall/README.md) separately. From the repository root, run the following commands with absolute paths to the executables.

```sh
node tools/memory/tests/test_snapshot.mjs CANDIDATE
node tools/memory/tests/compare_memory.mjs BASELINE CANDIDATE
node tools/recall/measure.mjs CANDIDATE BLOODY_TOOLS_RECALL
```

The measurement scripts emit JSON with run order and individual samples. Pipe either benchmark's JSON to `node tools/recall/report.mjs` to calculate the run medians, ranges and pooled p95. A failed request or assertion stops the run. All three measurement and test scripts create synthetic inputs in temporary directories.
