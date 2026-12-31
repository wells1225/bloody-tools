# Bloody Tools Memory (`bloody-tools-memory`)

`bloody-tools-memory` is a standalone knowledge-graph MCP server included with Bloody Tools, written in Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)). It is a drop-in stdio stand-in for `@modelcontextprotocol/server-memory` 2.2.4 that needs no Node.js runtime. Source lives in `tools/memory/` (workspace root `tools/workspace.blood`, sharing the stdio loop in `tools/mcp-stdio/`; standalone lock-test harness in `tools/memory-lock-test/`, never linked into `bloody-tools-memory` or packaged).

## What it does

It stores entities, relations, and observations in a local JSONL notes file and exposes all nine tools and the graph resource from `@modelcontextprotocol/server-memory` 2.2.4 with the same names, titles, descriptions, input and output JSON Schemas, annotations, `structuredContent`, pretty-printed JSON text content, skipped/not-found messages, duplicate handling, and result ordering:

- `create_entities`, `create_relations`, `add_observations`
- `delete_entities`, `delete_observations`, `delete_relations`
- `read_graph` (`entityTypes`, `observationLimit`)
- `search_nodes` (`query`, `limit`, `observationLimit`, Unicode case-insensitive matching)
- `open_nodes` (`names`, `observationLimit`)
- Resource `memory://knowledge-graph` (`resources/list` and `resources/read`, returning the full graph as formatted JSON).

## Repeated calls and compact recall

For files up to 8 MiB, a running server can reuse one parsed snapshot across consecutive `search_nodes` and `open_nodes` calls or consecutive saves. Each call still opens the file and checks its actual bytes. A writer checks under the usual lock and keeps a snapshot only after the replacement succeeds. A read after a write, a write after a read, or a changed file requires another parse. Files with malformed lines retain their normal warnings. The size cutoff applies to the file, not total RAM.

For ranked English results with a byte budget and optional compressed originals, see [Bloody Tools Recall](https://github.com/wells1225/bloody-tools/blob/v0.7.0/tools/recall/README.md). This optional Rust server uses a separate project database. The nine Memory tools and their JSONL format stay the same.

## How to turn it on

Run `bloody-tools setup` in a terminal:

- **If you do not have a Memory server yet:** choose **Memory (included with Bloody Tools, no Node needed)** from the numbered list, select the tools you want, and confirm with `y`.
- **If you already use `npx [-y] @modelcontextprotocol/server-memory`:** select your existing Memory entry and answer `y` when setup asks `Use Bloody Tools' own Memory for this? It gives the same answers and needs no Node. [y/N]`. Your server alias and tool names stay the same.
- **In scripts:** pick the `memory` alias directly with `bloody-tools setup --pick memory=create_entities,read_graph`, or add `--own-tools` to switch an existing official Memory entry.

## Where your notes are, how to back them up, and how to go back

- **Where notes are stored:**
  - If your client entry names `MEMORY_FILE_PATH`, `bloody-tools-memory` uses that variable (use a full path). Setup never reads or prints its value. If `MEMORY_FILE_PATH` is set only in your client's settings (such as `.claude.json`), set `MEMORY_FILE_PATH` in the same terminal before running `bloody-tools setup` so setup can start and index `bloody-tools-memory`.
  - Otherwise, Bloody Tools passes `--file` pointing to a folder outside Bloody Tools' own directories so removing or upgrading Bloody Tools never removes your notes:
    - Windows: `%LOCALAPPDATA%\bloody-tools-memory\memory.jsonl`
    - Linux and macOS: `$XDG_DATA_HOME/bloody-tools-memory/memory.jsonl` or `~/.local/share/bloody-tools-memory/memory.jsonl`
  - When switching an existing `npx` Memory entry without `MEMORY_FILE_PATH`, setup checks npm's default `_npx` cache. If it finds one `memory.jsonl` and the default destination does not exist yet, it copies that file after your final confirmation and leaves the original untouched. If both files already exist and are byte-for-byte identical, setup reuses the default file without copying. If it finds a legacy `memory.json`, multiple notes files, differing files at both places, or a custom/unreadable npm cache, it keeps the official server and tells you how to choose with `MEMORY_FILE_PATH`.
  - Setup checks `npm_config_cache`, `npm_config_userconfig`, the user `.npmrc`, and the entry or workspace `.npmrc`; if you set a custom npm cache only in npm's global `npmrc`, set `MEMORY_FILE_PATH` explicitly.
  - Remove the old official Memory entry from your client soon after switching: any notes written through the old entry later are not copied again.
- **How to back up your notes:** Copy the `memory.jsonl` file (once no agent call is writing to it) to another folder or backup drive. It is plain newline-delimited JSON in the exact format used by `@modelcontextprotocol/server-memory` 2.2.4.
- **How to go back to the official server:** Set `MEMORY_FILE_PATH` in your client's `@modelcontextprotocol/server-memory` entry to your `memory.jsonl` path (or copy `memory.jsonl` back), reconnect `@modelcontextprotocol/server-memory`, and remove or replace the `memory` entry in your Bloody Tools manifest and re-index. Both servers use the same JSONL format and lock protocol, so they can read each other's files without conversion.

## Command line, environment, and build

Command line:

- `bloody-tools-memory --file PATH`: path to the JSONL graph file. Wins over `MEMORY_FILE_PATH` when both are set, using the same `~` expansion, missing-folder check, and error rules.
- `bloody-tools-memory --version` (`-V`): prints version and official compatibility info.
- Unknown options, missing values, and repeated options exit non-zero with a single usage line on stderr.

Environment variables:

- `MEMORY_FILE_PATH` (required unless `--file PATH` is passed): path to the JSONL graph file. Supports leading `~` (`~` and `~/...` on all platforms; `~\...` on Windows). Parent directory must already exist; missing directories fail with an error naming the folder and are never created. The notes path must be a normal file; a named pipe with no writer makes both servers wait forever.
- `MEMORY_MAX_ENTITIES`, `MEMORY_MAX_RELATIONS`, `MEMORY_MAX_FILE_BYTES` (optional): positive whole numbers (`1` to `9007199254740991`). Invalid values stop startup.

Build requirement:

- Set `BLOOD_CPU=generic` and pass `--release` for shipped builds (for example, `BLOOD_CPU=generic BLOOD_JOBS=2 blood build --release -o target/bloody-tools-memory.exe`). Without `BLOOD_CPU=generic`, Blood targets newer processors only (`x86-64-v3`).

## Data safety, symlinks, and file locking

- **Untouched records and unreadable lines preserved verbatim:** The file is split on byte `0x0A` before UTF-8 validation. Any line containing invalid UTF-8 bytes, malformed JSON, non-object JSON, unknown record types, invalid entity/relation shapes, or JSON nested deeper than `128` containers is kept verbatim as raw bytes and written back unchanged on every save while all other records remain readable and editable. Untouched valid entity and relation lines are also written back from their original bytes unchanged (preserving escapes such as lone UTF-16 surrogates `\ud83d` and exact numeric formatting). When an entity is edited in place (`add_observations` or `delete_observations`), its extra fields keep both their raw key bytes and raw value slices verbatim (including distinct keys containing unpaired UTF-16 surrogates such as `"\ud83d"` and `"\ud83e"`).
- **Safe atomic saving:** Writes go to an exclusive sibling temp file (`<file>.<32hex>.tmp`), flush with `SyncMode.Ordered`, verify temp file identity (`FileId`) before closing, and atomically rename over the target (retrying briefly on Windows when another process holds the target open). In a Windows stress test with 2 busy readers continuously calling `read_graph` on a 1,500-entity file while a writer runs 200 sequential saves, `bloody-tools-memory` failed `0/200` writes with either Blood or official readers.
- **Orphaned temp files after a hard kill (`SIGKILL`):** If a process is hard-killed mid-save before the rename finishes, a `*.tmp` file can remain next to the memory file; it is safe to delete manually once no writer holds the lock.
- **Graceful stop on `SIGTERM` / `SIGINT` (Linux and macOS):** `bloody-tools-memory` opens one `std.sys.Signals` watcher for `SIGTERM` and `SIGINT` at startup and keeps it open for the life of the process on a dedicated thread synchronized with a single shared atomic state. While waiting for input, reading notes, or writing an ordinary reply, one signal exits immediately with `143` (`SIGTERM`) or `130` (`SIGINT`), even if the launcher had `SIGINT` ignored. While waiting for another process's lock, `bloody-tools-memory` stops waiting between retries without touching the other lock or leaving any files behind, replies that nothing was saved, and exits `143` or `130`. While saving, it finishes the in-flight save, releases the lock, sends the reply, starts nothing else, and exits `143` or `130` (or at most one second after the save if the client stopped reading stdout).
- **Closed or unread `stderr` and closed `stdout`:** On a healthy piped start, nothing is written to `stderr` (`running on stdio` is printed only when `stderr` is a terminal) and no stderr writer thread is started. No warning is written while `.lock` or `.lock.break` is held or while the state is `SAVING` (enforced by omitting `std.sys.Stdio` from the lock-acquisition and graph-operation functions). Warnings are collected in memory (capped for the lifetime of the process at 5 unreadable-line warnings plus 1 notice and 5 stale-lock warnings plus 1 notice) and handed only after the lock is released, `SAVING` ends, and the reply is flushed to a lazy, bounded (512-item FIFO) background writer thread using `write_err_bytes_no_sigpipe`. Startup and CLI failures (such as an invalid `MEMORY_MAX_ENTITIES`) use the same bounded writer thread. While the writer is stuck on a full unread `stderr`, excess warnings are dropped without blocking answers; at exit the program waits up to 200 ms for normal draining and then exits cleanly with the expected exit code (`0` on normal EOF, `1` on startup error, `143`/`130` on `SIGTERM`/`SIGINT`). When `stderr` is read normally, every warning and startup error arrives complete and in order before exit. On a closed `stdout` (any failed stdout write other than `WouldBlock`), `bloody-tools-memory` exits quietly with code `0`; any saved note stays saved and no lock or temp file is left behind.
- **Opened files (Linux audit):** Only `/proc/self/environ` once at startup plus the notes file and its lock and temporary files. No sockets are opened.
- **Permissions and read-only files:** Read-only targets are refused before replacement so they remain read-only and unchanged. On Linux and macOS, a new notes file is private to the user (`0600`), while the official server follows the umask (`0644` or `0664`); existing files retain their permission bits (`mode & 0o777`).
- **Symbolic links:** Saving through a link to a file replaces the link with a normal file (in both `bloody-tools-memory` and `@modelcontextprotocol/server-memory` 2.2.4), so the file it pointed to gets no new notes. A linked folder is fine — link the folder or pass the real file path.
- **Cross-process locking:** Every mutation acquires `<file>.lock` coordinated by `<file>.lock.break` using the official JSON payload (`{ pid, hostname, token }`), real OS PID liveness checks (`OpenProcess` + `WaitForSingleObject` on Windows; `kill(pid, 0)` on Linux and macOS), and 30-second staleness for locks from other hosts or unreadable locks. Both `.lock` and `.lock.break` are created via staged write + atomic hard link (`link_os`, falling back to `O_EXCL` if hard links are unsupported) so a hard kill cannot leave a 0-byte lock or guard file behind. `bloody-tools-memory` and `@modelcontextprotocol/server-memory` 2.2.4 can safely share one memory file.

## Differences from `@modelcontextprotocol/server-memory` 2.2.4

1. **Server identity and quiet start:** `initialize` reports `serverInfo` `{ "name": "bloody-tools-memory", "version": "0.1.0" }`, and `--version` prints `bloody-tools-memory 0.1.0 (compatible with @modelcontextprotocol/server-memory 2.2.4)`. `bloody-tools-memory 0.1.0 running on stdio` is printed to `stderr` only when `stderr` is a terminal (nothing is written to `stderr` on a healthy piped start).
2. **Explicit file path required and legacy `memory.json` migration is omitted:** Starting without `--file PATH` or `MEMORY_FILE_PATH` exits nonzero with an explanatory stderr message instead of falling back to a package-directory `memory.jsonl` or migrating `memory.json`.
3. **Relative path resolution:** A relative path (via `--file PATH` or `MEMORY_FILE_PATH`) resolves from the current working directory. The official server resolves `MEMORY_FILE_PATH` from its own package directory.
4. **Stdio transport only:** `--transport streamable-http` is not included.
5. **No resource subscriptions:** `resources/list` and `resources/read` work for `memory://knowledge-graph`, while `resources/subscribe`, `resources/unsubscribe`, and `notifications/resources/updated` are omitted (Blood `mcp` 0.0.23 has no per-resource update notification API).
6. **Supported MCP protocol versions:** Blood `mcp` 0.0.23 negotiates `2025-06-18`, `2025-11-25`, and `2026-07-28` (Bloody Tools uses `2025-11-25`). Older protocol versions answered by the official server (`2024-11-05`, `2025-03-26`) are not supported.
7. **Invalid UTF-8 lines kept as raw bytes:** Rather than replacing invalid UTF-8 bytes with `U+FFFD` when reading the whole file, `bloody-tools-memory` splits on byte `0x0A` first, treats only lines with invalid UTF-8 as unreadable, keeps their exact raw bytes unchanged across saves, and serves all other lines normally.
8. **Lone UTF-16 surrogate escapes:** Blood `str` values are valid UTF-8. On disk, untouched records and extra fields keep lone surrogate escapes (such as `\ud83d`) verbatim. When a record with a lone surrogate in its own `name`, `entityType`, or `observations` is returned by a read tool or edited in place, or when a client sends an unpaired surrogate escape in inbound JSON-RPC arguments, the unpaired surrogate is replaced with `U+FFFD` (`\ufffd`) so the request receives a normal id-matched response instead of stalling.
9. **JSON nesting limit on extra fields:** Blood's `std.json.decode` enforces a maximum nesting depth of `128` containers (`std.json.MAX_DEPTH`). Records with extra fields nested deeper than `128` levels are treated as unreadable and kept intact verbatim on disk without blocking valid records.
10. **Greek sigma search folding:** `search_nodes` folds Greek final sigma (`ς`, `U+03C2`) to `σ` (`U+03C3`) on both the query and stored text, so both `οδος` and `οδοσ` match `ΟΔΟΣ` (the official server matches `οδος` only).
11. **New file mode on Unix:** Newly created files default to `0600` (private to the user) rather than `0666 & ~umask`. Existing files keep their permission bits.
12. **Validation error wording:** Invalid arguments are refused under the same schema and boundary rules (including JSON whole numbers such as `2.0` and `2e0`) with `isError: true`, though the error text differs from Zod's messages.
13. **Inbound message size limit:** Messages over `10 MiB` (`10,485,760` bytes) receive a JSON-RPC `-32600` error and the server continues running.
14. **Closed stdout exit code:** At normal end of input both servers exit `0`. When `stdout` fails on a write (any error other than `WouldBlock`), `bloody-tools-memory` exits quietly with `0`, whereas the official Node server exits `1`.
15. **No background heartbeat thread:** The lock mtime is refreshed during `confirm_lock` waits and Windows rename retries rather than via a background `setInterval` timer (individual operations complete in milliseconds).

## Measured performance (Windows x64)

Measured with `tools/memory/tests/test_perf.mjs` on commit `9feffd8` (`bloody-tools-memory.exe`, generic `--release`, `1,233,920` bytes). Memory is **private memory** of the whole process tree excluding `conhost.exe` (with parent/child creation-time checking, median of 3 startup/idle copies). The memory saving comes from removing Node.js.

| Server | Ready (median) | Waiting (10 s, private) | After 5,000 calls (private) |
| --- | ---: | ---: | ---: |
| `bloody-tools-memory` (Blood 0.0.23) | 15.0 ms | 2.34 MiB | 3.47 MiB (0.62 s) |
| Official 2.2.4 (plain `node`) | 146.1 ms | 33.29 MiB | 108.08 MiB (2.83 s) |
| Official 2.2.4 (`npx`) | 745.5 ms | 115.80 MiB | — |

Latency per call on Windows x64 (median / p95):

| Operation | `bloody-tools-memory` | Official (plain `node`) |
| --- | ---: | ---: |
| Empty file: `read_graph` | 0.08 / 0.16 ms | 0.39 / 0.58 ms |
| Empty file: `search_nodes` | 0.10 / 0.20 ms | 0.37 / 0.55 ms |
| Empty file: `open_nodes` | 0.07 / 0.16 ms | 0.32 / 0.64 ms |
| Small file: `create_entities` (300 saves) | 6.00 / 6.96 ms | 3.69 / 4.35 ms |
| 5.00 MiB file (10,910 entities): `read_graph(obs=0)` | 24.59 / 29.21 ms | 33.75 / 53.58 ms |
| 5.00 MiB file: `search(lim=10, early)` | 5.66 / 6.61 ms | 14.05 / 21.73 ms |
| 5.00 MiB file: `search(full, 1 hit end)` | 7.39 / 8.34 ms | 15.51 / 18.12 ms |
| 5.00 MiB file: `search(full, no hit)` | 7.17 / 11.03 ms | 14.46 / 16.28 ms |
| 5.00 MiB file: `open_nodes(1)` | 5.49 / 6.51 ms | 12.75 / 15.07 ms |
| 5.00 MiB file: `add_observations` (lock + save) | 18.85 / 25.55 ms | 26.98 / 35.82 ms |

On the 5.00 MiB file, reading lines as slices without keeping save-only copies on read-only tools also lowered single-call peak private memory (`PeakPagefileUsage`) on Windows from `21.94` to `15.94 MiB` (`read_graph`), `19.53` to `16.09 MiB` (`search_nodes`), `19.50` to `15.92 MiB` (`open_nodes`), and `24.02` to `23.07 MiB` (`add_observations`). `search_nodes` uses one reused buffer and `std.bytes.find` for both ASCII and non-ASCII text. Two made-up patterns stay slower than the official server: "b first" (1,000 `b` + `a` searched in a long run of `b`) takes `21.3` vs `11.1 ms` on Linux and `4.2` vs `3.4 ms` on macOS, and "ab repeated" (500 `ab` + `aa`) takes `24.7` vs `18.8 ms` on Linux and `6.4` vs `4.7 ms` on macOS.

Small-file saves take longer on Windows (`6.00` vs `3.69 ms`) and macOS (`1.34` vs `0.69 ms`) because `bloody-tools-memory` flushes each save to disk (`Fs.sync(fd, .Ordered)`, `F_BARRIERFSYNC` on macOS) before replacing the target file so a power cut cannot leave an empty notes file (the official server skips flushing), and creates `.lock` and `.lock.break` via staged hard links so a hard kill cannot leave a 0-byte lock or guard file.

## Measured performance (Linux x86-64)

Measured with `tools/memory/tests/test_perf.mjs` on Ubuntu x86-64 with Node 26.9.0 at commit `311af1a` (program from `9feffd8`, **private memory**). `read_graph` on the 5 MB file is equal to the official server (`51.85` vs `51.69 ms`), not faster. The official full search took `18.5 ms` in an earlier run on the same machine, so the lead there is small. The files were in a folder held in RAM, so save times leave out real disk time.

| Metric | `bloody-tools-memory` | Official 2.2.4 (plain `node`) |
| --- | ---: | ---: |
| Ready | 2.4 ms | 134.0 ms |
| Idle memory (private) | 0.16 MiB | 34.64 MiB |
| After 5,000 calls (private) | 0.17 MiB | 76.56 MiB |
| With 5 MB file loaded (private, from `3b7e22b`) | 1.94 MiB | 283.41 MiB |
| Small save | 0.33 ms | 0.97 ms |
| 5 MB file: `read_graph` | 51.85 ms | 51.69 ms |
| 5 MB file: `search(lim=10, early)` | 15.50 ms | 18.15 ms |
| 5 MB file: `search(full, 1 hit end)` | 19.36 ms | 23.19 ms |
| 5 MB file: `search(full, no hit)` | 18.18 ms | 22.15 ms |
| 5 MB file: `open_nodes` | 14.67 ms | 16.60 ms |
| 5 MB file: `add_observations` | 29.27 ms | 32.85 ms |

## Measured performance (macOS arm64)

Measured with `tools/memory/tests/test_perf.mjs` on macOS 27.2.1 (arm64) with Node 26.9.0 at commit `311af1a` (program from `9feffd8`, **resident memory**, not directly comparable to the private-memory tables above). The macOS binary requires macOS 15.

| Metric | `bloody-tools-memory` | Official 2.2.4 (plain `node`) | Official 2.2.4 (`npx`) |
| --- | ---: | ---: | ---: |
| Ready | 2.3 ms | 68.8 ms | 469.8 ms |
| Idle memory (resident) | 2.92 MiB | 86.61 MiB | 249.83 MiB |
| After 5,000 calls (resident) | 3.06 MiB | 131.91 MiB | — |
| With 5 MB file loaded (resident, from `3b7e22b`) | 31.08 MiB | 324.09 MiB | — |
| Small save | 1.34 ms | 0.69 ms | — |
| 5 MB file: `read_graph` | 16.66 ms | 18.51 ms | — |
| 5 MB file: `search(lim=10, early)` | 3.36 ms | 8.54 ms | — |
| 5 MB file: `search(full, 1 hit end)` | 5.61 ms | 10.62 ms | — |
| 5 MB file: `search(full, no hit)` | 5.44 ms | 8.90 ms | — |
| 5 MB file: `open_nodes` | 3.30 ms | 7.55 ms | — |
| 5 MB file: `add_observations` | 7.20 ms | 13.54 ms | — |

Small saves take a little longer on macOS (`1.34` vs `0.69 ms`) because `bloody-tools-memory` flushes each save to disk (`Fs.sync(fd, .Ordered)`, `F_BARRIERFSYNC` on macOS) before replacing the file so a power cut cannot leave an empty notes file, while the official server does not flush.

## Notices

Upstream license notices for Anomaly's Blood libraries (`std`, `jsonrpc`, `mcp`), Unicode License V3 (for `std/unicode.blood`), musl libc (for Linux static musl binaries), and attribution for `@modelcontextprotocol/server-memory` 2.2.4 live in `tools/memory/NOTICES.txt`.
