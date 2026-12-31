# Bloody Tools Thinking (`bloody-tools-thinking`)

`bloody-tools-thinking` is a small, standalone MCP server built for Bloody Tools in Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)). It is a drop-in stdio stand-in for `@modelcontextprotocol/server-sequential-thinking` 2.2.2 (by the Model Context Protocol project) that needs no Node.js runtime, keeps no files or locks, and runs on a single thread on healthy runs (lazily spawning one bounded stderr writer thread only if a warning or CLI error is emitted). On Linux it opens only `/proc/self/environ` once at startup and opens no other files or sockets.

## What it does

It exposes the `sequentialthinking` tool with the same title, description, input and output JSON Schemas, annotations, two-space pretty JSON reply, and `structuredContent` as `@modelcontextprotocol/server-sequential-thinking` 2.2.2:

- Tracks `thoughtHistoryLength` up to `MAX_THOUGHT_HISTORY` (default `1000`).
- Raises `totalThoughts` to `thoughtNumber` when `thoughtNumber` is higher.
- Records a branch only when both `branchFromThought` and a non-empty `branchId` are given, drops a branch when its last kept thought is evicted, and returns `branches` in JavaScript `Object.keys` order (canonical array indices `0` to `4294967294` ascending first, then all other strings in insertion order; `__proto__` and `constructor` are ordinary branch names).
- Accepts lenient agent inputs matching the official server: booleans as `true`/`false` or `"true"`/`"false"` in any case; positive safe integers as numbers (`3`, `3.0`, `1e2`), strings (`"3"`, `" 42 "`, `"+3"`, `"3."`, `".5e1"`, `"0x10"`, `"0b101"`, `"0o10"`, `"007"`), or `true` (`1`), while rejecting `false`, `null` (including on optional numbers), fractions, and values outside `1..9007199254740991`.
- Never stores the `thought` text in memory (only whether a kept step belongs to a branch), so long sessions with large thoughts keep flat memory.

## How to turn it on

Run `bloody-tools setup` in a terminal:

- **If you do not have Sequential Thinking yet:** choose **Sequential Thinking (included with Bloody Tools, no Node needed)** from the numbered list, select `sequentialthinking`, and confirm with `y`.
- **If you already use `npx [-y] @modelcontextprotocol/server-sequential-thinking`:** select your existing entry and answer `y` when setup asks `Use Bloody Tools' own Sequential Thinking for this? It gives the same answers and needs no Node. [y/N]`. Your alias, `MAX_THOUGHT_HISTORY`, and `DISABLE_THOUGHT_LOGGING` environment names stay the same.
- **In scripts:** pick `sequential-thinking` directly with `bloody-tools setup --pick sequential-thinking=sequentialthinking`, or pass `--own-tools` to switch an existing official entry.

## How to start and build

Start over stdio:

```sh
bloody-tools-thinking
bloody-tools-thinking --transport stdio
bloody-tools-thinking --version
```

Environment variables:

- `MAX_THOUGHT_HISTORY` (optional): positive whole number (`1` to `9007199254740991`, default `1000`). Invalid values fall back to `1000` and write one warning to stderr after the first reply has been flushed.
- `DISABLE_THOUGHT_LOGGING` (optional): accepted and ignored (thought boxes are never written to stderr).

Build shipped binaries with `BLOOD_CPU=generic` and `--release` (from `tools/`):

```sh
BLOOD_CPU=generic BLOOD_JOBS=2 blood build bloody_tools_thinking.main --release -o ../target/bloody-tools-thinking.exe
```

Without `BLOOD_CPU=generic`, Blood targets newer processors only (`x86-64-v3`).

## Differences from `@modelcontextprotocol/server-sequential-thinking` 2.2.2

1. **Server identity, quiet start, and non-blocking stderr:** `initialize` reports `serverInfo` `{ "name": "bloody-tools-thinking", "version": "0.1.0" }`, and `--version` prints `bloody-tools-thinking 0.1.0 (compatible with @modelcontextprotocol/server-sequential-thinking 2.2.2)`. Nothing is written to stderr on a healthy piped start (`bloody-tools-thinking 0.1.0 running on stdio` is printed only when stderr is a terminal) and no stderr writer thread is started. Warnings (such as an invalid `MAX_THOUGHT_HISTORY`, queued after the first reply) and CLI startup errors go through a lazy, bounded background writer thread that waits at most 200 ms at exit if stderr is full and unread, so an unread stderr pipe never blocks an answer or exit while still delivering complete messages when stderr is read normally.
2. **No thought-box logging to stderr:** Thought boxes are never drawn or logged to stderr, preventing private thought text from entering log files and preventing an unread stderr pipe from stalling the server. `DISABLE_THOUGHT_LOGGING` is accepted with no effect.
3. **Stdio transport only:** `--transport stdio` (or `--transport=stdio`) is accepted; `--transport streamable-http` exits non-zero with an explanatory line on stderr. Unknown command-line flags are also refused with a short usage line and non-zero exit (the official server ignores unrelated flags).
4. **No signal handler:** Because nothing is saved to disk, default OS signal handling stops the process immediately.
5. **Inbound message size limit:** Messages over `10 MiB` (`10,485,760` bytes) receive a JSON-RPC `-32600` error and the server continues answering.
6. **Supported MCP protocol versions:** Blood `mcp` 0.0.23 negotiates `2025-06-18`, `2025-11-25`, and `2026-07-28`. Older protocol versions (`2024-11-05`, `2025-03-26`) are not supported.
7. **Unpaired UTF-16 surrogate escapes:** Unpaired `\uD800`..`\uDFFF` escapes in inbound JSON strings (such as a `branchId`) are replaced with `U+FFFD` (`\ufffd`) so the request receives a normal id-matched reply instead of an id-less parse error.
8. **Lenient number forms omitted:** Single-element arrays such as `[3]` or `["3"]` (which JavaScript coerces via `Number([3]) === 3`) and sub-precision decimal strings that round to an integer in IEEE 754 `f64` (such as `"1.0000000000000000000001"` or `"0.99999999999999999999"`) are refused instead of coerced.
9. **Validation error wording:** Bad calls return `isError: true` and leave history and branches unchanged, though the error text differs from Zod's messages.
10. **Closed stdout exit code:** At normal end of input both servers exit `0`. When stdout fails on a write (any error other than `WouldBlock`), `bloody-tools-thinking` exits quietly with `0`, whereas the official Node server exits `1`.

## Measured performance (Windows x64)

Measured with `tools/thinking/tests/test_edge_and_perf.mjs` at commit `470dfb7`, alternating between `bloody-tools-thinking.exe` (generic `--release`, `931,840` bytes) and `@modelcontextprotocol/server-sequential-thinking` 2.2.2 started with plain `node` (`DISABLE_THOUGHT_LOGGING=true`). Memory is **private memory** of the process tree excluding `conhost.exe` (with parent/child creation-time checking); the memory saving comes from removing Node.js.

| Metric | `bloody-tools-thinking` | Official 2.2.2 (plain `node`) |
| --- | ---: | ---: |
| Ready (median of 3) | 13.7 ms | 147.5 ms |
| Idle memory (10 s, private) | 2.23 MiB | 32.28 MiB |
| 5,000 calls (total) | 0.15 s | 0.49 s |
| Per-call latency (median / p95) | 0.024 / 0.059 ms | 0.074 / 0.191 ms |
| Private memory after 5,000 calls | 2.26 MiB | 117.71 MiB |
| After 1,500 thoughts x 100 KB (150 MB text, private) | 2.43 MiB | — |

## Measured performance (Linux x86-64)

Measured on Ubuntu x86-64 with Node 26.9.0 at commit `3b7e22b` (**private memory**).

| Metric | `bloody-tools-thinking` | Official 2.2.2 (plain `node`) |
| --- | ---: | ---: |
| Ready | 2.3 ms | 131.4 ms |
| Idle memory (private) | 1.00 MiB | 34.21 MiB |
| After 5,000 calls (private) | 1.04 MiB | 104.48 MiB |

## Measured performance (macOS arm64)

Measured on macOS 27.2.1 (arm64) with Node 26.9.0 at commit `3b7e22b` (**resident memory**, not directly comparable to the private-memory tables above).

| Metric | `bloody-tools-thinking` | Official 2.2.2 (plain `node`) |
| --- | ---: | ---: |
| Ready | 2.4 ms | 73.9 ms |
| Idle memory (resident) | 2.48 MiB | 85.03 MiB |
| After 5,000 calls (resident) | 2.73 MiB | 156.33 MiB |

## Credit and notices

`bloody-tools-thinking` is made for Bloody Tools and implements the interface and behavior of `@modelcontextprotocol/server-sequential-thinking` 2.2.2 by the Model Context Protocol project (a Series of LF Projects, LLC). Upstream licenses — including the Anomaly Blood MIT license, musl libc MIT notice (for Linux static musl builds), and the Apache License 2.0 and MIT License for the copied tool description — are in `tools/thinking/NOTICES.txt`.
