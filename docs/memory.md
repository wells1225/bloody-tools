# Brisk Memory (`brisk-memory`)

`brisk-memory` is a standalone Blood implementation of the MCP knowledge-graph server specified by `@modelcontextprotocol/server-memory` 2.2.4 over stdio, requiring no Node.js runtime. Source lives in `tools/memory/` and builds with Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)).

## Covered tools and resource

All nine tools match `@modelcontextprotocol/server-memory` 2.2.4 on names, titles, descriptions, input and output JSON Schemas, annotations, `structuredContent`, pretty-printed JSON text content, skipped/not-found messages, duplicate handling, and result ordering:

- `create_entities`, `create_relations`, `add_observations`
- `delete_entities`, `delete_observations`, `delete_relations`
- `read_graph` (`entityTypes`, `observationLimit`)
- `search_nodes` (`query`, `limit`, `observationLimit`, Unicode case-insensitive matching)
- `open_nodes` (`names`, `observationLimit`)

Resource:

- `memory://knowledge-graph` (`resources/list` and `resources/read`, returning the full graph as formatted JSON).

Environment variables:

- `MEMORY_FILE_PATH` (required): path to the JSONL graph file. Supports leading `~` (`~` and `~/...` on all platforms; `~\...` on Windows). Parent directory must already exist; missing directories fail with an error naming the folder and are never created.
- `MEMORY_MAX_ENTITIES`, `MEMORY_MAX_RELATIONS`, `MEMORY_MAX_FILE_BYTES` (optional): positive whole numbers (`1` to `9007199254740991`). Invalid values stop startup.

## Data safety, symlinks, and file locking

- **Preservation:** Malformed lines, non-object JSON lines, invalid entity/relation records, unknown record types, and extra fields on valid entities or relations are preserved unchanged on every save.
- **Strict UTF-8:** If the memory file contains invalid UTF-8 bytes, `brisk-memory` refuses the read/write with an error and leaves the file untouched rather than silently replacing bytes with `U+FFFD`.
- **Safe atomic saving:** Writes go to an exclusive sibling temp file (`<file>.<32hex>.tmp`), flush with `SyncMode.Ordered`, verify temp file identity (`FileId`) before closing, and atomically rename over the target (retrying briefly on Windows when another process holds the target open).
- **Permissions and read-only files:** Read-only targets are refused before replacement so they remain read-only and unchanged. On Linux and macOS, existing files retain their permission bits (`mode & 0o777`).
- **Symbolic links:** Matches `@modelcontextprotocol/server-memory` 2.2.4 — loads follow the symlink and read target contents and permission bits through the open handle; saves verify target writability and atomically rename the temp file over the symlink path itself (replacing the link with a regular file keeping the target's mode bits).
- **Cross-process locking:** Every mutation acquires `<file>.lock` coordinated by `<file>.lock.break` using the official JSON payload (`{ pid, hostname, token }`), real OS PID liveness checks (`OpenProcess` + `WaitForSingleObject` on Windows; `kill(pid, 0)` on Linux and macOS), and 30-second staleness for locks from other hosts or unreadable locks. Both `.lock` and `.lock.break` are created via staged write + atomic hard link (`link_os`, falling back to `O_EXCL` if hard links are unsupported) so a hard kill cannot leave a 0-byte lock or guard file behind. `brisk-memory` and `@modelcontextprotocol/server-memory` 2.2.4 can safely share one memory file.

## Differences from `@modelcontextprotocol/server-memory` 2.2.4

1. **`MEMORY_FILE_PATH` is required and legacy `memory.json` migration is omitted:** Starting without `MEMORY_FILE_PATH` exits nonzero with an explanatory stderr message instead of falling back to a package-directory `memory.jsonl` or migrating `memory.json`.
2. **Stdio transport only:** `--transport streamable-http` is not included.
3. **No resource subscriptions:** `resources/list` and `resources/read` work for `memory://knowledge-graph`, while `resources/subscribe`, `resources/unsubscribe`, and `notifications/resources/updated` are omitted (Blood `mcp` 0.0.23 has no per-resource update notification API).
4. **Supported MCP protocol versions:** Blood `mcp` 0.0.23 negotiates `2025-06-18`, `2025-11-25`, and `2026-07-28` (Brisk uses `2025-11-25`). Older protocol versions answered by the official server (`2024-11-05`, `2025-03-26`) are not supported.
5. **Invalid UTF-8 is refused rather than replaced:** Preserves original bytes on disk instead of replacing invalid UTF-8 sequences with `U+FFFD`.
6. **New file mode on Unix:** Newly created files default to `0600` (private to the user) rather than `0666 & ~umask`. Existing files keep their permission bits.
7. **Argument validation error messages:** Invalid arguments are refused under the same schema and boundary rules with `isError: true`, though the error text differs from Zod's messages.
8. **Inbound message size limit:** Configured to 16 MiB per JSON-RPC frame (`max_message_bytes`).
9. **No background heartbeat thread:** The lock mtime is refreshed during `confirm_lock` waits and Windows rename retries rather than via a background `setInterval` timer (individual operations complete in milliseconds).

## Measured performance (Windows x64)

Measured with `tools/memory/tests/test_perf.mjs` (private memory of the whole process tree excluding `conhost.exe`, median of 3 startup/idle copies). The memory saving comes from removing Node.js.

| Server | Ready (median) | Waiting (10 s) | After 5,000 calls |
| --- | ---: | ---: | ---: |
| `brisk-memory` (Blood 0.0.23) | 15.7 ms | 2.34 MiB | 3.48 MiB (0.59 s) |
| Official 2.2.4 (plain `node`) | 187.0 ms | 33.40 MiB | 107.45 MiB (2.93 s) |
| Official 2.2.4 (`npx`) | 794.8 ms | 115.22 MiB | — |

Latency per call (median / p95):

| Operation | `brisk-memory` | Official (plain `node`) |
| --- | ---: | ---: |
| Empty file: `read_graph` | 0.07 / 0.20 ms | 0.36 / 0.59 ms |
| Empty file: `search_nodes` | 0.07 / 0.15 ms | 0.36 / 0.46 ms |
| Empty file: `open_nodes` | 0.07 / 0.17 ms | 0.32 / 0.45 ms |
| 5.00 MiB file (10,910 entities): `read_graph(obs=0)` | 32.50 / 36.58 ms | 34.03 / 54.34 ms |
| 5.00 MiB file: `search_nodes(limit=10)` | 13.46 / 14.02 ms | 16.71 / 26.74 ms |
| 5.00 MiB file: `open_nodes(1)` | 12.64 / 13.00 ms | 12.93 / 14.93 ms |
| 5.00 MiB file: `add_observations` (lock + save) | 27.90 / 30.19 ms | 27.62 / 32.33 ms |

## Notices

Upstream license notices for Anomaly's Blood libraries (`std`, `jsonrpc`, `mcp`, `mcp.stdio`) and attribution for `@modelcontextprotocol/server-memory` 2.2.4 live in `tools/memory/NOTICES.txt`.
