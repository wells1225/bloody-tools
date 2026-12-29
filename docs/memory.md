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
- **Closed or unread `stderr` and closed `stdout`:** On a healthy piped start, nothing is written to `stderr` (the `running on stdio` line is printed only when `stderr` is a terminal), so an already-full `stderr` pipe never delays `initialize` or any answer. No warning is written while `.lock` or `.lock.break` is held or while the state is `SAVING` (enforced by omitting `std.sys.Stdio` from the lock-acquisition and graph-operation functions). Warnings are collected in memory (capped for the lifetime of the process at 5 unreadable-line warnings plus 1 notice and 5 stale-lock warnings plus 1 notice) and flushed via `write_err_bytes_no_sigpipe` (ignoring errors) only after the lock is released, `SAVING` ends, and the reply is flushed. Even if `stderr` is closed or already completely full and unread, the client still receives its reply, the note is saved with no leftover lock/temp files, and one `SIGTERM`/`SIGINT` exits cleanly (`143`/`130`). On a closed `stdout` (any failed stdout write other than `WouldBlock`), `brisk-memory` exits quietly with code `0`; any saved note stays saved and no lock or temp file is left behind.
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

Measured with `tools/memory/tests/test_perf.mjs` (`brisk-memory.exe`, generic `--release`, `1,173,504` bytes; private memory of the whole process tree excluding `conhost.exe` with parent/child creation-time checking, median of 3 startup/idle copies). The memory saving comes from removing Node.js.

| Server | Ready (median) | Waiting (10 s) | After 5,000 calls |
| --- | ---: | ---: | ---: |
| `brisk-memory` (Blood 0.0.23) | 15.2 ms | 2.34 MiB | 3.47 MiB (0.58 s) |
| Official 2.2.4 (plain `node`) | 146.4 ms | 33.58 MiB | 107.26 MiB (2.59 s) |
| Official 2.2.4 (`npx`) | 762.4 ms | 115.49 MiB | — |

Latency per call (median / p95):

| Operation | `brisk-memory` | Official (plain `node`) |
| --- | ---: | ---: |
| Empty file: `read_graph` | 0.06 / 0.13 ms | 0.30 / 0.79 ms |
| Empty file: `search_nodes` | 0.06 / 0.17 ms | 0.27 / 0.42 ms |
| Empty file: `open_nodes` | 0.06 / 0.14 ms | 0.32 / 0.55 ms |
| Small file: `create_entities` (300 saves) | 6.23 / 7.21 ms | 3.71 / 4.19 ms |
| 5.00 MiB file (10,910 entities): `read_graph(obs=0)` | 28.03 / 31.76 ms | 34.73 / 53.39 ms |
| 5.00 MiB file: `search_nodes(limit=10)` | 10.14 / 12.78 ms | 16.10 / 27.33 ms |
| 5.00 MiB file: `open_nodes(1)` | 9.51 / 15.06 ms | 13.05 / 15.40 ms |
| 5.00 MiB file: `add_observations` (lock + save) | 19.84 / 33.78 ms | 31.24 / 48.21 ms |

Small-file saves take about 7 ms (up to 10 ms seen when run from a temporary folder) against about 4 ms for the official server, measured across four alternating rounds of 300 saves from the same folder, because `brisk-memory` flushes the temporary file to disk (`SyncMode.Ordered`) before renaming (the official server skips flushing and can lose the file in a power cut) and creates `.lock` and `.lock.break` via staged hard links so a hard kill cannot leave a 0-byte lock or guard file.

## Measured performance (Linux x86-64 and macOS Apple silicon)

Measured at commit `36c860e`. Linux numbers are from Ubuntu 26.04.1 (private memory); macOS numbers are from macOS 27.2.1 on Apple silicon (memory footprint). The macOS binary requires macOS 15.

| Metric | Linux (Ubuntu 26.04.1): ours / official | macOS 27.2.1 (Apple silicon): ours / official |
| --- | --- | --- |
| Idle memory | 1.24 / 34.8 MiB (private) | 1.4 / 42 MB (footprint) |
| After a 5 MiB file is read | 1.71 / 94.2 MiB | 39 / 126 MB |
| Ready | 1.1 / 127 ms | 2.2 / 66 ms |
| Small save | 1.41 to 1.56 / 1.02 to 1.08 ms | 1.23 to 1.33 / 0.67 to 0.70 ms |
| Threads when idle | 2 / 7 | 2 / 7 |

macOS keeps freed memory with the process, so the post-5 MiB footprint row is higher there than on Linux.

## Notices

Upstream license notices for Anomaly's Blood libraries (`std`, `jsonrpc`, `mcp`), Unicode License V3 (for `std/unicode.blood`), musl libc (for Linux static musl binaries), and attribution for `@modelcontextprotocol/server-memory` 2.2.4 live in `tools/memory/NOTICES.txt`.
