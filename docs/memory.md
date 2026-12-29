# Brisk Memory (`brisk-memory`)

`brisk-memory` is a standalone Blood implementation of the MCP knowledge-graph server specified by `@modelcontextprotocol/server-memory` 2.2.4 over stdio, requiring no Node.js runtime. Source lives in `tools/memory/` (workspace root `tools/workspace.blood`, sharing the stdio loop in `tools/mcp-stdio/`; standalone lock-test harness in `tools/memory-lock-test/`, never linked into `brisk-memory`) and builds with Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)).

## Covered tools and resource

All nine tools match `@modelcontextprotocol/server-memory` 2.2.4 on names, titles, descriptions, input and output JSON Schemas, annotations, `structuredContent`, pretty-printed JSON text content, skipped/not-found messages, duplicate handling, and result ordering:

- `create_entities`, `create_relations`, `add_observations`
- `delete_entities`, `delete_observations`, `delete_relations`
- `read_graph` (`entityTypes`, `observationLimit`)
- `search_nodes` (`query`, `limit`, `observationLimit`, Unicode case-insensitive matching)
- `open_nodes` (`names`, `observationLimit`)

Resource:

- `memory://knowledge-graph` (`resources/list` and `resources/read`, returning the full graph as formatted JSON).

## Command line, environment, and build

Command line:

- `brisk-memory --file PATH`: path to the JSONL graph file. Wins over `MEMORY_FILE_PATH` when both are set, using the same `~` expansion, missing-folder check, and error rules.
- `brisk-memory --version` (`-V`): prints version and official compatibility info.
- Unknown options, missing values, and repeated options exit non-zero with a single usage line on stderr.

Environment variables:

- `MEMORY_FILE_PATH` (required unless `--file PATH` is passed): path to the JSONL graph file. Supports leading `~` (`~` and `~/...` on all platforms; `~\...` on Windows). Parent directory must already exist; missing directories fail with an error naming the folder and are never created. The notes path must be a normal file; a named pipe with no writer makes both servers wait forever.
- `MEMORY_MAX_ENTITIES`, `MEMORY_MAX_RELATIONS`, `MEMORY_MAX_FILE_BYTES` (optional): positive whole numbers (`1` to `9007199254740991`). Invalid values stop startup.

Build requirement:

- Set `BLOOD_CPU=generic` and pass `--release` for shipped builds (for example, `BLOOD_CPU=generic BLOOD_JOBS=2 blood build --release -o target/brisk-memory.exe`). Without `BLOOD_CPU=generic`, Blood targets newer processors only (`x86-64-v3`).

## Data safety, symlinks, and file locking

- **Untouched records and unreadable lines preserved verbatim:** The file is split on byte `0x0A` before UTF-8 validation. Any line containing invalid UTF-8 bytes, malformed JSON, non-object JSON, unknown record types, invalid entity/relation shapes, or JSON nested deeper than `128` containers is kept verbatim as raw bytes and written back unchanged on every save while all other records remain readable and editable. Untouched valid entity and relation lines are also written back from their original bytes unchanged (preserving escapes such as lone UTF-16 surrogates `\ud83d` and exact numeric formatting). When an entity is edited in place (`add_observations` or `delete_observations`), its extra fields keep both their raw key bytes and raw value slices verbatim (including distinct keys containing unpaired UTF-16 surrogates such as `"\ud83d"` and `"\ud83e"`).
- **Safe atomic saving:** Writes go to an exclusive sibling temp file (`<file>.<32hex>.tmp`), flush with `SyncMode.Ordered`, verify temp file identity (`FileId`) before closing, and atomically rename over the target (retrying briefly on Windows when another process holds the target open). In a Windows stress test with 2 busy readers continuously calling `read_graph` on a 1,500-entity file while a writer runs 200 sequential saves, `brisk-memory` failed `0/200` writes with either Blood or official readers.
- **Orphaned temp files after a hard kill (`SIGKILL`):** If a process is hard-killed mid-save before the rename finishes, a `*.tmp` file can remain next to the memory file; it is safe to delete manually once no writer holds the lock.
- **Graceful stop on `SIGTERM` / `SIGINT` (Linux and macOS):** `brisk-memory` opens one `std.sys.Signals` watcher for `SIGTERM` and `SIGINT` at startup and keeps it open for the life of the process on a dedicated thread synchronized with a single shared atomic state. While waiting for input, reading notes, or writing an ordinary reply, one signal exits immediately with `143` (`SIGTERM`) or `130` (`SIGINT`), even if the launcher had `SIGINT` ignored. While waiting for another process's lock, `brisk-memory` stops waiting between retries without touching the other lock or leaving any files behind, replies that nothing was saved, and exits `143` or `130`. While saving, it finishes the in-flight save, releases the lock, sends the reply, starts nothing else, and exits `143` or `130` (or at most one second after the save if the client stopped reading stdout).
- **Closed or unread `stderr` and closed `stdout`:** On a healthy piped start, nothing is written to `stderr` (`running on stdio` is printed only when `stderr` is a terminal) and no stderr writer thread is started. No warning is written while `.lock` or `.lock.break` is held or while the state is `SAVING` (enforced by omitting `std.sys.Stdio` from the lock-acquisition and graph-operation functions). Warnings are collected in memory (capped for the lifetime of the process at 5 unreadable-line warnings plus 1 notice and 5 stale-lock warnings plus 1 notice) and handed only after the lock is released, `SAVING` ends, and the reply is flushed to a lazy, bounded (512-item FIFO) background writer thread using `write_err_bytes_no_sigpipe`. Startup and CLI failures (such as an invalid `MEMORY_MAX_ENTITIES`) use the same bounded writer thread. While the writer is stuck on a full unread `stderr`, excess warnings are dropped without blocking answers; at exit the program waits up to 200 ms for normal draining and then exits cleanly with the expected exit code (`0` on normal EOF, `1` on startup error, `143`/`130` on `SIGTERM`/`SIGINT`). When `stderr` is read normally, every warning and startup error arrives complete and in order before exit. On a closed `stdout` (any failed stdout write other than `WouldBlock`), `brisk-memory` exits quietly with code `0`; any saved note stays saved and no lock or temp file is left behind.
- **Opened files (Linux audit):** Only `/proc/self/environ` once at startup plus the notes file and its lock and temporary files. No sockets are opened.
- **Permissions and read-only files:** Read-only targets are refused before replacement so they remain read-only and unchanged. On Linux and macOS, a new notes file is private to the user (`0600`), while the official server follows the umask (`0644` or `0664`); existing files retain their permission bits (`mode & 0o777`).
- **Symbolic links:** Saving through a link to a file replaces the link with a normal file (in both `brisk-memory` and `@modelcontextprotocol/server-memory` 2.2.4), so the file it pointed to gets no new notes. A linked folder is fine — link the folder or pass the real file path.
- **Cross-process locking:** Every mutation acquires `<file>.lock` coordinated by `<file>.lock.break` using the official JSON payload (`{ pid, hostname, token }`), real OS PID liveness checks (`OpenProcess` + `WaitForSingleObject` on Windows; `kill(pid, 0)` on Linux and macOS), and 30-second staleness for locks from other hosts or unreadable locks. Both `.lock` and `.lock.break` are created via staged write + atomic hard link (`link_os`, falling back to `O_EXCL` if hard links are unsupported) so a hard kill cannot leave a 0-byte lock or guard file behind. `brisk-memory` and `@modelcontextprotocol/server-memory` 2.2.4 can safely share one memory file.

## Differences from `@modelcontextprotocol/server-memory` 2.2.4

1. **Server identity and quiet start:** `initialize` reports `serverInfo` `{ "name": "brisk-memory", "version": "0.1.0" }`, and `--version` prints `brisk-memory 0.1.0 (compatible with @modelcontextprotocol/server-memory 2.2.4)`. `brisk-memory 0.1.0 running on stdio` is printed to `stderr` only when `stderr` is a terminal (nothing is written to `stderr` on a healthy piped start).
2. **Explicit file path required and legacy `memory.json` migration is omitted:** Starting without `--file PATH` or `MEMORY_FILE_PATH` exits nonzero with an explanatory stderr message instead of falling back to a package-directory `memory.jsonl` or migrating `memory.json`.
3. **Relative path resolution:** A relative path (via `--file PATH` or `MEMORY_FILE_PATH`) resolves from the current working directory. The official server resolves `MEMORY_FILE_PATH` from its own package directory.
4. **Stdio transport only:** `--transport streamable-http` is not included.
5. **No resource subscriptions:** `resources/list` and `resources/read` work for `memory://knowledge-graph`, while `resources/subscribe`, `resources/unsubscribe`, and `notifications/resources/updated` are omitted (Blood `mcp` 0.0.23 has no per-resource update notification API).
6. **Supported MCP protocol versions:** Blood `mcp` 0.0.23 negotiates `2025-06-18`, `2025-11-25`, and `2026-07-28` (Brisk uses `2025-11-25`). Older protocol versions answered by the official server (`2024-11-05`, `2025-03-26`) are not supported.
7. **Invalid UTF-8 lines kept as raw bytes:** Rather than replacing invalid UTF-8 bytes with `U+FFFD` when reading the whole file, `brisk-memory` splits on byte `0x0A` first, treats only lines with invalid UTF-8 as unreadable, keeps their exact raw bytes unchanged across saves, and serves all other lines normally.
8. **Lone UTF-16 surrogate escapes:** Blood `str` values are valid UTF-8. On disk, untouched records and extra fields keep lone surrogate escapes (such as `\ud83d`) verbatim. When a record with a lone surrogate in its own `name`, `entityType`, or `observations` is returned by a read tool or edited in place, or when a client sends an unpaired surrogate escape in inbound JSON-RPC arguments, the unpaired surrogate is replaced with `U+FFFD` (`\ufffd`) so the request receives a normal id-matched response instead of stalling.
9. **JSON nesting limit on extra fields:** Blood's `std.json.decode` enforces a maximum nesting depth of `128` containers (`std.json.MAX_DEPTH`). Records with extra fields nested deeper than `128` levels are treated as unreadable and kept intact verbatim on disk without blocking valid records.
10. **Greek sigma search folding:** `search_nodes` folds Greek final sigma (`ς`, `U+03C2`) to `σ` (`U+03C3`) on both the query and stored text, so both `οδος` and `οδοσ` match `ΟΔΟΣ` (the official server matches `οδος` only).
11. **New file mode on Unix:** Newly created files default to `0600` (private to the user) rather than `0666 & ~umask`. Existing files keep their permission bits.
12. **Validation error wording:** Invalid arguments are refused under the same schema and boundary rules (including JSON whole numbers such as `2.0` and `2e0`) with `isError: true`, though the error text differs from Zod's messages.
13. **Inbound message size limit:** Messages over `10 MiB` (`10,485,760` bytes) receive a JSON-RPC `-32600` error and the server continues running.
14. **Closed stdout exit code:** At normal end of input both servers exit `0`. When `stdout` fails on a write (any error other than `WouldBlock`), `brisk-memory` exits quietly with `0`, whereas the official Node server exits `1`.
15. **No background heartbeat thread:** The lock mtime is refreshed during `confirm_lock` waits and Windows rename retries rather than via a background `setInterval` timer (individual operations complete in milliseconds).

## Measured performance (Windows x64)

Measured with `tools/memory/tests/test_perf.mjs` on commit `cc1b388` (`brisk-memory.exe`, generic `--release`, `1,232,384` bytes). Memory is **private memory** of the whole process tree excluding `conhost.exe` (with parent/child creation-time checking, median of 3 startup/idle copies). The memory saving comes from removing Node.js.

| Server | Ready (median) | Waiting (10 s, private) | After 5,000 calls (private) |
| --- | ---: | ---: | ---: |
| `brisk-memory` (Blood 0.0.23) | 16.4 ms | 2.34 MiB | 3.48 MiB (0.60 s) |
| Official 2.2.4 (plain `node`) | 150.5 ms | 32.96 MiB | 107.07 MiB (2.59 s) |
| Official 2.2.4 (`npx`) | 763.2 ms | 116.11 MiB | — |

Latency per call on Windows x64 (median / p95):

| Operation | `brisk-memory` | Official (plain `node`) |
| --- | ---: | ---: |
| Empty file: `read_graph` | 0.06 / 0.23 ms | 0.34 / 0.81 ms |
| Empty file: `search_nodes` | 0.07 / 0.17 ms | 0.31 / 0.43 ms |
| Empty file: `open_nodes` | 0.06 / 0.18 ms | 0.29 / 0.54 ms |
| Small file: `create_entities` (300 saves) | 6.05 / 7.00 ms | 3.70 / 4.23 ms |
| 5.00 MiB file (10,910 entities): `read_graph(obs=0)` | 24.85 / 27.83 ms | 36.08 / 53.67 ms |
| 5.00 MiB file: `search(lim=10, early)` | 5.63 / 6.29 ms | 18.70 / 23.55 ms |
| 5.00 MiB file: `search(full, 1 hit end)` | 7.48 / 10.03 ms | 19.02 / 21.85 ms |
| 5.00 MiB file: `search(full, no hit)` | 5.90 / 6.98 ms | 19.99 / 24.17 ms |
| 5.00 MiB file: `open_nodes(1)` | 5.50 / 5.96 ms | 17.32 / 27.25 ms |
| 5.00 MiB file: `add_observations` (lock + save) | 18.31 / 22.44 ms | 33.05 / 38.67 ms |

On the 5.00 MiB file, walking the notes file as slices and skipping `raw_line`/extra-field copies on read-only tools also lowered single-call peak private memory (`PeakPagefileUsage`) on Windows from `21.94` to `15.94 MiB` (`read_graph`), `19.53` to `16.09 MiB` (`search_nodes`), `19.50` to `15.92 MiB` (`open_nodes`), and `24.02` to `23.07 MiB` (`add_observations`). `search_nodes` scans all-ASCII fields in place with zero per-field allocations and reuses a single scratch buffer for non-ASCII fields.

Small-file saves take longer on Windows (`6.05` vs `3.70 ms`) and macOS (`1.32` vs `0.69 ms`) because `brisk-memory` flushes each save to disk (`Fs.sync(fd, .Ordered)`, `F_BARRIERFSYNC` on macOS) before replacing the target file so a power cut cannot leave an empty notes file (the official server skips flushing), and creates `.lock` and `.lock.break` via staged hard links so a hard kill cannot leave a 0-byte lock or guard file.

## Measured performance (Linux x86-64)

Measured on Ubuntu x86-64 with Node 26.9.0 at commit `3b7e22b` (**private memory**). `read_graph` on the 5 MB file is equal to the official server on Linux (`52.22` vs `51.06 ms`), not faster. Full-scan search after the zero-allocation search change (`cc1b388`) is not measured yet on Linux.

| Metric | `brisk-memory` | Official 2.2.4 (plain `node`) |
| --- | ---: | ---: |
| Ready | 2.4 ms | 135.1 ms |
| Idle memory (private) | 0.15 MiB | 34.27 MiB |
| After 5,000 calls (private) | 0.16 MiB | 79.22 MiB |
| With 5 MB file loaded (private) | 1.94 MiB | 283.41 MiB |
| Small save | 0.34 ms | 0.93 ms |
| 5 MB file: `read_graph` | 52.22 ms | 51.06 ms |
| 5 MB file: `search(lim=10, early)` | 16.43 ms | 21.53 ms |
| 5 MB file: `search(full, 1 hit end)` | not measured yet | not measured yet |
| 5 MB file: `search(full, no hit)` | not measured yet | not measured yet |
| 5 MB file: `open_nodes` | 15.01 ms | 16.55 ms |
| 5 MB file: `add_observations` | 30.43 ms | 32.71 ms |

## Measured performance (macOS arm64)

Measured on macOS 27.2.1 (arm64) with Node 26.9.0 at commit `3b7e22b` (**resident memory**, not directly comparable to the private-memory tables above). The macOS binary requires macOS 15. Full-scan search after the zero-allocation search change (`cc1b388`) is not measured yet on macOS.

| Metric | `brisk-memory` | Official 2.2.4 (plain `node`) | Official 2.2.4 (`npx`) |
| --- | ---: | ---: | ---: |
| Ready | 2.4 ms | 69.0 ms | 401.4 ms |
| Idle memory (resident) | 2.86 MiB | 87.11 MiB | 250.08 MiB |
| After 5,000 calls (resident) | 3.02 MiB | 125.73 MiB | — |
| With 5 MB file loaded (resident) | 31.08 MiB | 324.09 MiB | — |
| Small save | 1.32 ms | 0.69 ms | — |
| 5 MB file: `read_graph` | 16.31 ms | 19.04 ms | — |
| 5 MB file: `search(lim=10, early)` | 3.85 ms | 10.79 ms | — |
| 5 MB file: `search(full, 1 hit end)` | not measured yet | not measured yet | — |
| 5 MB file: `search(full, no hit)` | not measured yet | not measured yet | — |
| 5 MB file: `open_nodes` | 3.36 ms | 7.56 ms | — |
| 5 MB file: `add_observations` | 7.29 ms | 12.32 ms | — |

Small saves take a little longer on macOS (`1.32` vs `0.69 ms`) because `brisk-memory` flushes each save to disk (`Fs.sync(fd, .Ordered)`, `F_BARRIERFSYNC` on macOS) before replacing the file so a power cut cannot leave an empty notes file, while the official server does not flush.

## Notices

Upstream license notices for Anomaly's Blood libraries (`std`, `jsonrpc`, `mcp`), Unicode License V3 (for `std/unicode.blood`), musl libc (for Linux static musl binaries), and attribution for `@modelcontextprotocol/server-memory` 2.2.4 live in `tools/memory/NOTICES.txt`.
