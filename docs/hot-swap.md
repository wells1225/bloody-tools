# Hot-swap tool definitions

Use hot-swap to refresh the tools of an already configured MCP server while a session is open. It is **off by default**. Watching adds periodic file reads, and some clients keep using old definitions even after a notification.

## Start a session

Keep both the source manifest and the indexed catalog in a trusted directory outside the workspace. Anyone who can publish a catalog can change the available tools and rotate `node_bundle_sha256` on configured servers. Review the [backend trust boundaries](backends.md#lifecycle-and-trust-boundaries) first.

```sh
bloody-tools --root /srv/project mcp --catalog /etc/bloody-tools/catalog.json --hot-swap
```

For a client that launches Bloody Tools, add `"--hot-swap"` to its MCP argument array alongside `"--catalog", "/etc/bloody-tools/catalog.json"`. Compact mode and `--full` both work. The flag requires `mcp` and `--catalog`. Hot-swap checks every server at startup and refuses a session if a launch path fails the workspace checks.

## Publish an update

Update the trusted server and its source manifest. Review the allow list and expected schemas before publishing. Indexing starts the configured servers.

```sh
bloody-tools --root /srv/project index --replace /etc/bloody-tools/servers.json /etc/bloody-tools/catalog.json
```

Plain `index MANIFEST CATALOG` refuses an existing destination. With `--replace`, an existing destination must be an indexed Bloody Tools catalog. Bloody Tools rejects unrelated files and source manifests before it starts any backend. Keep the source manifest and output catalog in separate files.

Bloody Tools validates the new catalog, writes and syncs a temporary file in the same directory, then atomically replaces the catalog. A successful index can still change a pinned field, in which case the running session rejects that update.

For manual publication, index to a new sibling file, inspect it, sync it, then use a same-filesystem atomic replacement over the regular catalog file. Avoid editing the live file in place or deleting it first. Keep a known-good copy for rollback and publish it the same way.

- On Linux and macOS, catalog reads use `O_NOFOLLOW` and require a regular file. A sibling rename keeps readers on a complete version.
- On Linux, `index --replace` refuses files with extended attributes, including SELinux labels (`security.selinux`). In the trusted catalog directory, run `bloody-tools index servers.json catalog.next.json`. Check the new file's contents, permissions and SELinux label, then sync it. Use `mv catalog.next.json catalog.json` in that directory for an atomic rename.
- On Windows, Bloody Tools rejects reparse points and keeps backend consoles hidden. For access, sharing or lock conflicts during replacement, the indexer retries up to 20 times at 10 ms intervals and rechecks the destination before each attempt.
- `--replace` preserves existing file permissions and Windows ACLs. It refuses read-only files, links, directories and metadata it cannot preserve, including Linux extended ACLs. Protect the parent directory as well.

If Windows reports `recovery_required`, inspect the catalog and the recovery files named in the error before publishing again. A `backup_retained` error means the update succeeded but Windows kept the previous file.

## What can change

| Publish while connected | Restart the session |
| --- | --- |
| Tool allow lists, descriptions, input schemas and cached Gateway actions | Add, remove or rename a server alias |
| `idle_ms`, `timeout_ms` and `max_live` | Change `server_name`, `command`, `args`, `cwd` or `pass_env` |
| Add or rotate a valid `node_bundle_sha256` | Remove a pinned digest or change `node_compile_cache`, `cache_gateway` or `warden_workspace` |
| | Change `extras` or the offered prompts, resources or resource templates |

The server checks catalog metadata every 150 ms, including during steady traffic. It reads and hashes the file when metadata changes, at the handshake, before answering `tools/list` and every 20 polling intervals (about 3 seconds). The periodic read catches same-length edits that preserve file timestamps. Disk access, validation, scheduling and backend shutdown can add delay.

An in-flight call finishes against its original catalog. If the poll is due, Bloody Tools checks for updates immediately after sending the reply. It never replays a call that might have reached a backend.

Changes before initialization are silent. Changes during initialization coalesce into one notification after `notifications/initialized`. A ready session sends `notifications/tools/list_changed` only when the advertised tool list changes. Timing changes retire the affected backend silently. Unchanged servers stay warm within `max_live`. When the limit shrinks, exited entries go first, then the least recently used live servers.

## Handle stale calls

Refresh with `tools/list` or, in compact mode, ask `bloody_tools_help` for a tool by name. A recently removed tool returns JSON-RPC error `-32602` with the generation in which it disappeared.

Preflight applies only to tools and Gateway action shortcuts added or changed since startup. For unchanged startup tools, the backend still handles argument validation and type coercion.

For a clear mismatch, Bloody Tools returns a tool result with `isError: true` before starting or calling the backend. Parse the JSON in `content[0].text`. It includes `code: "schema_mismatch"`, the tool, generation, a message and the current input schema as `current_schema` when its encoded size is **16 KiB or less**. Correct the arguments before submitting a new request.

Preflight checks required keys, simple property types and unions, `enum`, `const` and unexpected keys in unambiguous closed objects. It leaves complex constraints such as references and combinators to the backend. Passing preflight does not guarantee acceptance.

## Measured client behavior

These [client trials](rd/hot-swap-tools.md) measured discovery on specific versions. The timings below start at the client notification or next turn, separately from catalog polling.

| Client and mode | New names | Changed schema on an existing name |
| --- | --- | --- |
| Claude Code 2.1.358, default, between turns | Refetched in 2 ms, available next turn | The model may retain the old schema until a mismatch |
| Claude Code 2.1.358, default, mid-turn | Refetched in 6 ms, available in the same turn | The existing prompt still contained the old schema |
| Codex CLI 0.177.4, default | Ignored the notification. Reconnect for new names | Recovered on the first corrected request using `current_schema` |
| Codex CLI 0.177.4, `--enable mcp_tool_list_changed` | Refetched at the next turn start in 7 ms | Used the updated schema on that turn without a retry |

The Codex flag was experimental in that version. For clients that cache schemas, consider a new tool name for incompatible changes.

## Troubleshooting

- **`catalog reload rejected` on stderr** means the last accepted catalog remains active. Correct malformed JSON, size limits, unsafe paths or missing directories. Transient I/O errors must occur on two consecutive reads before Bloody Tools logs them. It logs identical repeated failures once. Repeated path or cache failures delay retries by one second. A metadata change or `tools/list` triggers an immediate check.
- **`Server … changed pinned …`** identifies a launch setting that requires a restart. Restore the previous configuration or review the new settings and restart deliberately.
- **No new tools** can indicate a client cache. Check `capabilities.tools.listChanged` in the initialization response, confirm the published path, then request `tools/list`. Check stderr for rejected changes.
- **Windows replacement still fails** when another process holds an incompatible handle beyond the retry window. Close that handle and publish again.

## Reproduce the measurements

Build the CLI and benchmark from the same checkout. On Windows append `.exe` to both executable paths.

```sh
cargo build --release --locked -j 2 --bin bloody-tools --example hot_swap
target/release/examples/hot_swap target/release/bloody-tools 11
```

The optional trial count defaults to 11 and must be odd from 5 to 101. The benchmark indexes a built-in synthetic peer in a temporary directory. Each trial alternates the order of the off/on pair, runs 100 native calls per session, samples memory immediately and after one idle second, then tests an idle atomic swap, list refresh and stale-call rejection in a fresh session. The peer runs only during fixture preparation.

The three JSON lines report minimum, median, maximum and p95 for metrics with at least 100 samples. Round trips pool all calls. Times use the units in each field name. Resident memory is the Windows working set or Linux RSS. On macOS the two resident fields are zero because those samples are unavailable. Peak memory uses the Windows peak working set or Unix `wait4`. The benchmark checks responses and fails if a backend starts during measurement.
