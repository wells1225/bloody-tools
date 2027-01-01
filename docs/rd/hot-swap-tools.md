# Hot-swap tool definitions in a running MCP session

Bloody Tools can refresh an indexed catalog without restarting the MCP connection. The feature is opt-in. See [Hot-swap tool definitions](../hot-swap.md) for setup, publication and recovery.

## Design goals and evidence

A developer updating a server during a long conversation should be able to keep the conversation and use the revised tools. The design keeps Bloody Tools' existing constraints.

- Check capabilities, workspace boundaries and launch settings without interactive prompts. External services such as T3 Tool Gateway enforce their own policies.
- Keep backends lazy. A session with no calls can run without a backend process. The default limit is one live backend.
- Accept an entire validated catalog or keep the last accepted one. A partial write must never remove working tools or change launch settings.
- Keep the synchronous Rust implementation and existing dependencies. A single catalog file does not require an async runtime or a filesystem watcher crate.

| Goal | Evidence |
| --- | --- |
| No reconnect across turns on supporting clients | Claude Code 2.1.358 and Codex CLI 0.177.4 with `--enable mcp_tool_list_changed` both discovered new tools in a persistent session. |
| Notify within 500 ms of an idle atomic swap | The [Windows measurements](../performance.md) recorded a median of 90 ms and a range of 15 to 151 ms across 11 trials. A running call can delay the poll. |
| Preserve default behavior | The default session uses the single-threaded `protocol::serve` loop. The flag-off integration case checks `listChanged: false` and ignores disk edits. |
| Keep the idle memory increase small | The same Windows trials recorded median idle working sets of 5,488 KiB by default and 5,556 KiB with hot-swap. No backend started during measurement. These are working sets, distinct from the roughly 1 to 2 MiB idle RSS design baseline. |
| Finish each in-flight call on its original generation | The slow-peer test blocks a call across publication and checks reply, notification and queued list response order. |
| Catch stale arguments before execution | The integration tests check the returned schema, backend event log, unchanged-tool argument forwarding and complex schema cases. The Windows trials measured a median of 55 µs for a stale-call rejection. |

These historical measurements cover the builds and workloads described in the [benchmark report](../performance.md). Client refresh times below use a different starting event.

## Prior art and alternatives

MCP versions 2024-11-05 through 2025-11-25 support tool list changes. A server advertises support during `initialize`.

```json
{"capabilities":{"tools":{"listChanged":true}}}
```

The notification has no request ID, tool diff or generation number.

```json
{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}
```

Clients can fetch the new list with `tools/list`. A later `tools/call` carries no evidence of which schema the caller saw.

Process wrappers such as `mcp-reloader` and development wrappers built with `chokidar` or `watchdog` watch source files and restart a resident child. They can queue calls across restarts. Aggregators such as FastMCP proxies and `mcp-proxy` can combine backend lists and forward or generate change notifications. Common implementation risks include advertising refresh support for static catalogs, accepting stale arguments before a refetch and interleaving frames from separate stdout writers.

Bloody Tools considered three alternatives.

1. Manual reconnect or session restart requires no polling, but can discard transient state.
2. Checking only on `tools/list` or `tools/call` avoids the extra thread. A client waiting for a notification before listing would miss an idle edit.
3. Forwarding notifications from live backends requires keeping those backends resident. That conflicts with lazy startup, the default `max_live = 1` and verification against a trusted index.

File polling, atomic replacement, fallback to a known-good snapshot and MCP notifications are established techniques. The distinctive choice here is to combine an offline index, pinned launch settings, selective retention of warm clients and bounded feedback about stale arguments. The index can change while every backend is stopped.

## Session architecture

### Startup and polling

`src/cli.rs` accepts `--hot-swap` for `mcp --catalog FILE`. Other commands and a missing catalog return `invalid_argument`. `mcp --hot-swap --help` displays the command guide without starting a session. By default there is no catalog polling or extra reader thread. With hot-swap, only the tools capability changes to `listChanged: true`. Prompts and resources keep `listChanged: false`.

`src/protocol.rs` runs one stdin reader and one session loop. The reader acquires the stdin lock inside its thread, after Windows releases the private console. It passes frames, oversized-input events and EOF through `mpsc::sync_channel(16)`. The main loop owns `&mut Workspace` and is the sole stdout writer. A separate watcher would require ordering two event streams and coordinating their shutdown.

The main loop uses `recv_timeout` and a monotonic 150 ms deadline. It checks the deadline between requests and after flushing each reply, even under steady traffic. EOF lets the loop drop the receiver and join the reader. A broken stdout pipe can end the session without waiting for a reader blocked on open stdin. Dropping the backends closes peer inputs before waiting for exits.

The poll compares file length, modification time and platform metadata. Unix uses the device and inode. Windows uses creation time, last write time and file size. An unchanged regular file with a previously accepted or deterministically rejected snapshot usually needs only a metadata check. A full read hashes the bytes with SHA-256. The handshake, `tools/list` and every twentieth polling interval force a read to detect same-length edits on filesystems with coarse timestamps. The stamp for a read comes from the open file handle so a concurrent rename cannot associate bytes with the wrong file.

### Publication and validation

A catalog is [trusted executable configuration](../backends.md). Plain `bloody-tools index MANIFEST CATALOG` requires a new output path. `bloody-tools index --replace MANIFEST CATALOG` supports atomic replacement. It checks an existing destination for a valid indexed catalog before launching backends. For manual publication, index to a sibling file, inspect and sync it, then rename it over the catalog on the same filesystem. The [publication guide](../hot-swap.md#publish-an-update) covers SELinux labels and Windows replacement errors.

`src/backends/mod.rs` pins the startup alias set and launch settings. Native session permissions for writing, Git, system access, browsing, Firecrawl and Blood remain fixed. Server configuration follows these rules.

| Can change while connected | Requires a restart |
| --- | --- |
| `allow`, `tools` and cached Gateway `actions` on existing servers | Add, remove or rename an alias |
| `idle_ms`, `timeout_ms`, `max_live` | Change `server_name`, `command`, `args`, `cwd`, `pass_env`, `node_compile_cache`, `cache_gateway` or `warden_workspace` |
| Add or rotate `node_bundle_sha256` with bundle verification | Remove a pinned digest, change `extras` or change offered prompts, resources or templates |

Full reads apply the session's workspace policy, require a regular file and reject links and reparse points. The catalog limit is 512 KiB. Validation checks JSON complexity, the version, server count, launch pins, indexed schemas, the 128-tool and 128-extra limits, and server paths. The session retains its last accepted generation if any check fails. The publisher can change available tools and rotate a bundle digest, so the catalog directory must stay trusted.

Accepted and deterministically rejected digests avoid repeated decoding. A missing working directory or Node compile cache can recover with identical bytes. Repeated recoverable failures back off for one second unless metadata changes or the session forces a refresh. Missing files, sharing conflicts, access errors from the filesystem and other transient I/O failures produce a diagnostic only after two consecutive failures. Policy, format and size errors report immediately. The error category and digest suppress duplicate diagnostics.

### Call ordering and warm clients

A call runs synchronously against its generation's `Arc<Server>`. A due reload waits until the reply has been flushed. Bloody Tools never cancels or replays a call that may have reached a backend.

On an accepted change, `Backends::reload_catalog` compares each server with its predecessor. Unchanged clients stay warm. Changed clients retire, including those with timing-only updates. When `max_live` shrinks, exited clients go first, then the least recently used live clients. Every retiring client receives `shutdown()` before any is dropped, so exit grace periods can overlap.

The session clears the discovery index with `ws.discovery.take()` on each configuration change. It compares the actual advertised lists before and after reload. Compact mode omits Gateway action shortcuts, so a changed action summary can update `bloody_tools_help` without changing the list. Full mode advertises those shortcuts. Changes before initialization are silent. Changes during initialization coalesce into one notification after `notifications/initialized`. A ready session sends a notification only for an advertised change.

### Stale calls

The session starts at generation 1. It remembers up to 256 removed names and their removal generations. A recently removed name returns JSON-RPC `-32602` with refresh guidance. A name present again leaves the removal history.

Only tools and Gateway action shortcuts added or changed during the session receive argument preflight. Unchanged startup tools retain backend validation and coercion. A change remains tracked through later generations while the name stays present.

`Schema::validate_arguments` in `src/backends/schema.rs` checks unconditional required keys and simple top-level property types, including nullable unions. It accepts finite integral floats for integers and compares numeric values such as `1` and `1.0` equally for `enum` and `const`. It rejects unknown keys only for an unambiguous closed object. References, combinators, patterns, formats, numeric bounds and nested constraints stay with the backend. Full-mode Gateway shortcuts also require the wrapper and an `args` object.

A clear violation returns an MCP tool result with `isError: true` before execution. The JSON in `content[0].text` carries `code: "schema_mismatch"`, the generation, tool name and message. It includes `current_schema` up to 16 KiB encoded, well below the 1 MiB frame limit. Clients can request `tools/list` or use `bloody_tools_help` in compact mode. Delivery still checks server paths, the bundle digest, live tool definitions and Gateway actions.

## Client trials on 2026-12-31

The protocol trials used a persistent synthetic MCP server advertising `tools.listChanged`. Version 1 exposed `spike_echo(msg: string)`. An atomic state change switched to version 2, replaced `msg` with required strings `payload` and `tag`, added `spike_ping(code: string)` and emitted a notification. Stale echo calls returned `schema_mismatch` and the current input schema. These trials measured discovery and model behavior. They did not evaluate client permission policies.

### Compatibility matrix

| Client and mode | When the client requested `tools/list` | New name | Changed schema on an existing name | Fallback |
| --- | --- | --- | --- | --- |
| Claude Code 2.1.358, default, between turns | 2 ms after notification | Available next turn | The next turn used the new arguments in the observed run | For cached definitions, return the schema or use a versioned name |
| Claude Code 2.1.358, default, mid-turn | 6 ms after notification | Available in the same turn | The model still saw the old echo schema | Return the schema or use a new name |
| Codex CLI 0.177.4, default | No refetch | Unavailable | The first corrected request succeeded using `current_schema` | Reconnect for new names or enable the experimental flag |
| Codex CLI 0.177.4, `--enable mcp_tool_list_changed` | +7 ms from the next turn's start | Available next turn | Both calls succeeded on the first attempt | No reconnect needed across turns in this trial |

### Claude Code 2.1.358

Claude Code ran in print mode with streaming JSON input and output and one MCP configuration. It probed `server/discover` with protocol version `2026-07-28`, then negotiated `2025-11-25` through `initialize`, sent `notifications/initialized` and listed version 1.

| Event between turns | UTC |
| --- | --- |
| First call to `spike_echo({"msg":"hello-v1"})` | 18:30:11.795 |
| Atomic switch to version 2 | 18:30:12.824 |
| Server sent `notifications/tools/list_changed` | 18:30:12.859 |
| Client sent `tools/list` | 18:30:12.861 |

On the next turn, the same connection returned `v2-pong:LIVE-V2` and `v2-echo:after-swap[ok]` for calls using the new name and revised arguments. A separate between-turn trial repeated the 2 ms refetch at 18:31:54.791 to 18:31:54.793 UTC.

In the mid-turn trial the first echo call arrived at 18:30:47.149 UTC. The server sent the notification at 18:30:47.151 and the client listed tools at 18:30:47.157. At 18:30:49.501 the model saw the full schema for the new name and successfully called `spike_ping({"code":"MID-TURN"})`. It reported that the existing echo definition in its context still allowed only `msg`. A client refetch therefore cannot establish which arguments the model will use.

### Codex CLI 0.177.4

Each trial used a persistent `codex app-server --stdio` session and one server connection. In this version, `codex features list` reported `mcp_tool_list_changed` as under development and disabled by default.

With default settings, the initial list at 18:33:29.674 UTC contained only echo. The server sent a change notification at 18:33:36.762. The client issued no second list request. The next turn still saw only `spike_echo(msg: string)`. A stale call at 18:33:43.561 returned the new schema. The model sent `{"payload":"after-swap","tag":"LIVE-V2"}` at 18:33:45.821, 2.26 seconds later, and received `v2-echo:after-swap[LIVE-V2]`. This was a new client request after a pre-execution error.

In a separate default-mode trial, `config/mcpServer/reload` returned `{}` without refreshing the active connection. The new name remained unavailable. Echo again recovered through the mismatch response.

With `--enable mcp_tool_list_changed`, the server sent the notification at 18:34:47.451 UTC. The client waited until the next turn to list tools. The turn began at Unix millisecond 1798742090486 and the request arrived at 1798742090493. Both `v2-echo:after-swap[LIVE-V2]` and `v2-pong:LIVE-V2` succeeded without a correction.

### End-to-end verification with the release binary

A separate Codex CLI 0.177.4 trial enabled `mcp_tool_list_changed` and connected to the compiled Bloody Tools executable running `mcp --root <workspace> --catalog <catalog> --hot-swap`.

1. The first turn called `demo__spike_echo({"msg":"e2e-v1"})`. Bloody Tools started the backend on demand, verified its schema and returned `v1-echo:e2e-v1`.
2. An atomic catalog replacement revised echo and added `demo__spike_ping`. The old backend received EOF. Bloody Tools sent `notifications/tools/list_changed`.
3. On the next turn the client refreshed the list. The new backend started on demand and returned `v2-pong:BLOODY-LIVE` and `v2-echo:e2e-v2[rust]`. The MCP session stayed open throughout.

## Recommendation

Keep `--hot-swap` opt-in for 1.0. Client support varies by version, flag and turn boundary. A versioned tool name can help when a client caches the previous input schema. Changes to launch settings or negotiated capabilities still require a deliberate restart.

The integration suite in `tests/hot_swap.rs` exercises the CLI, live additions and removals, consecutive updates during initialization, stale calls, slow calls, recovery after rejected publications, warm-client retention, Gateway discovery and broken stdout. The [benchmark instructions](../hot-swap.md#reproduce-the-measurements) use synthetic peers and temporary files.
