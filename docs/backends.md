# Connect existing MCP tools

Use a catalog when a specialist already implements a workflow, such as desktop approvals or repository reviews. Bloody Tools reads cached descriptions locally. Setup probes, indexing, and calls start the configured programs. An idle native session needs no Node, Python, or backend process.

Use [`bloody-tools switch`](switch.md) to move existing Claude Code or Codex servers into Bloody Tools. Use [`bloody-tools setup`](setup.md) to choose individual tools and print connection commands. Follow the manual steps below to configure a new server or set advanced options.

## Prepare a trusted manifest

1. Put the source manifest and generated catalog in an operator-controlled directory. Keep both outside any workspace that can be edited. Use a trusted executable, script, working directory, and PATH.
2. Start with the [two-server example](../examples/servers.json). Replace every path with the corresponding absolute path on the current host. Drop servers or tools you do not need. Never put credentials in arguments or schemas.
3. Check the allowed tools before indexing. Granting `tool_call` delegates actions to the Gateway's current policy. Use a smaller list with only `tool_search`, `tool_describe`, and `tool_status` for discovery without actions. In that case remove `cache_gateway`.
4. Point each program at its own trusted working directory. On Windows, `command` must end in `.exe`. Put a Node entry script in `args`, followed by `mcp`. Use the Node version required by that service.

For another stdio server, choose an alias such as `docs`. The `server_name` must equal its MCP `serverInfo.name`. Use its actual MCP tool names in `allow`. A minimal entry looks like this.

```json
{
  "version": 1,
  "servers": {
    "docs": {
      "server_name": "local-docs",
      "command": "/opt/docs/docs-server",
      "args": ["--stdio"],
      "cwd": "/opt/docs",
      "allow": ["search"]
    }
  }
}
```

Bloody Tools starts each explicit command directly with its argument array. It passes on the variables that the official MCP TypeScript SDK passes by default, plus locale, temporary-directory, and XDG folder variables. On Windows that includes the system drive, Program Files, `ProgramData`, `ComSpec`, and `PATHEXT`. The full list for each system is `INHERITED` in `src/backends/client.rs`. Name any other required variables in `pass_env`. Only list variable names. Bloody Tools does not add a shell, interpret pipelines, or import client settings.

## Speed up Node startup

For T3 Tool Gateway and Repo Warden, [prepare a single file per server](prepare.md) to cut repeated module loading. You can also use the compile cache alone.

For TypeScript servers, use a Node release that supports both the server and the [Node compile cache](https://nodejs.org/api/module.html#module-compile-cache). The tested profile runs both servers with Node 26.14.0. Repo Warden specifies Node 26 or later.

1. Choose a private, persistent directory outside any workspace that agents can edit. Create a separate subdirectory for each server. The account that runs Bloody Tools must be able to write there.
2. Set each server's `node_compile_cache` to its subdirectory's absolute path. For example, add `"node_compile_cache": "/var/cache/bloody-tools/gateway"` to the Gateway entry. Use a different path for Warden. Omit the setting to keep the previous behavior.
3. [Index the manifest](#build-and-inspect-the-catalog). Indexing runs both servers in sequence and usually fills their caches. Node can write compiled modules at exit. During indexing, Bloody Tools allows each cache-enabled server up to one second to finish after closing its input. Normal switches keep their 120 ms shutdown limit and proceed as soon as the old process exits.
4. Check that the directories contain files after a clean shutdown. A Node version change or empty directory can make the next launch slower.
5. Keep the caches under the same access controls as the server code. Only the corresponding trusted server should write to each directory. Plan for disk use across Node versions.

Bloody Tools passes this path as `NODE_COMPILE_CACHE` only to the selected child. Do not set that variable through `pass_env` at the same time. Node manages the compiled code and checks source changes. On an unsupported runtime or cache write failure, the runtime can continue without caching.

Each launch checks the live server identity and schemas. Tool calls execute against current data. Gateway actions go through the live Gateway. To switch faster between two servers, add `"max_live": 2` beside `"version": 1` in the manifest and re-index. This uses more memory while both servers are open. After both idle timers expire, only Bloody Tools remains.

## Speculative pre-warming

Add `--speculative-prewarm` to `bloody-tools mcp` or `bloody-tools rpc` to start a likely server after sending a reply. The flag is off by default because even an unused server runs third-party code and consumes memory.

Bloody Tools sends only `initialize`, `notifications/initialized`, and `tools/list` to check the server name and allowed schemas. It never sends a speculative `tools/call`, `prompts/get`, or `resources/read`, and requests no approval.

A real call can reuse a ready server. If the handshake is still in progress, the call waits up to the time left in the handshake's `timeout_ms`. The call itself then gets a separate `timeout_ms`.

- Help by exact tool name selects its server. A scored help query needs a strong backend match. A native result at the top or close to the best score suppresses a guess. Exact matches across more servers than available slots also suppress it.
- During the session, Bloody Tools learns which server usually follows the last one or two tools. It keeps up to 16 recent tools and 64 transition records. Native tools count as possible next calls, which lowers the odds of predicting a server.

A sequence prediction can start a different server only when a slot is free. Set `max_live` to at least 2 to allow this while the previous server is active. With `max_live` set to 1, the previous server must idle out first.

To tune the defaults, add this top-level `prewarm` block to the manifest and re-index. The block alone does not enable pre-warming.

```json
{
  "prewarm": {
    "max_slots": 1,
    "ttl_ms": 4000,
    "min_cold_ms": 20,
    "max_consecutive_misses": 3
  }
}
```

| Setting | Range | Effect |
| --- | --- | --- |
| `max_slots` | 1 to 3 | Limit unclaimed servers, including handshakes in progress. They count toward `max_live`. |
| `ttl_ms` | 100 to 30000 | Close an unused server after this many milliseconds following the handshake, capped by its `idle_ms`. Set `idle_ms` to 0 to skip that server. |
| `min_cold_ms` | 0 to 10000 | Skip future guesses for a server whose measured startup took less than this many milliseconds. |
| `max_consecutive_misses` | 1 to 10 | After this many unused launches expire or get evicted, wait for a successful real call before guessing that server again. |

A guess never evicts a server claimed by a call. A real call can discard an unused guess to make room. A failed speculative launch or handshake disables further guesses for that server for the session.

Windows gives each speculative server a separate hidden console with `CREATE_NO_WINDOW` and a Job Object. Linux and macOS use process groups. On EOF, Bloody Tools signals shutdown in parallel and cancels pending handshakes before waiting for cleanup.

## Build and inspect the catalog

Index from a trusted workspace. The indexer starts each server in sequence, negotiates MCP, and reads its tool schemas. For a cached Gateway it also searches and describes actions. Review the result before connecting an agent.

```sh
bloody-tools --root /srv/project index /etc/bloody-tools/servers.json /etc/bloody-tools/catalog-v1.json
bloody-tools --catalog /etc/bloody-tools/catalog-v1.json tools
bloody-tools --catalog /etc/bloody-tools/catalog-v1.json tools recording
bloody-tools --catalog /etc/bloody-tools/catalog-v1.json help gateway__screen.record_status
```

A catalog is executable configuration. Protect it as carefully as the programs it names. It includes absolute paths, allow lists, and cached schemas. Do not use a catalog supplied by an untrusted checkout. Do not copy a Windows catalog onto a Linux server.

If a running server announces that its tools changed, Bloody Tools returns the reply it was waiting for. Before the next call to that server, it lists the tools again. It refuses the call if an allowed tool no longer matches the catalog, or if the server announces another change during each of three listings.

Indexing creates a new file. It refuses an existing destination. After an upgrade, index to a new path, inspect changed names, permissions, and schemas, then point the client at the new file and restart its session. Keep the previous path for rollback.

## Prompts and resources

Add `"extras": true` to a server in the manifest to pass on the prompts and resources it offers. Without it, the catalog, `initialize` answer, and behavior stay the same. Listing prompts, resources, or resource templates answers from the last `bloody-tools index` without starting a server; a prompt or resource request starts the server that owns it. Prompt names are `alias__name`. Resources keep their own address. Bloody Tools refuses a catalog where two servers claim overlapping addresses.

Indexing stores the prompt fields `name`, `title`, `description`, `arguments`; the resource fields `uri`, `name`, `title`, `description`, `mimeType`, `size`, `annotations`; and the template fields `uriTemplate`, `name`, `title`, `description`, `mimeType`, `annotations`. Lists that change while Bloody Tools runs are not passed on: index again to refresh, though reading any address that fits still works. Subscriptions, argument completion, icons, app screens, and a resource over about 1 MiB are also not passed on.

## Call a specialist

Add `"--catalog", "/etc/bloody-tools/catalog-v1.json"` to the MCP client's argument array. Keep the native permission flags independent. A catalog can enable operations outside the workspace, including changes, without `--allow-write`.

| Interface | How to call an indexed tool |
| --- | --- |
| CLI | `bloody-tools --catalog FILE docs__search --stdin` with a JSON arguments object on stdin |
| `call` or `rpc` | `{"tool":"docs__search","args":{"query":"timeout"}}` |
| Compact or full MCP | Call `docs__search` with the backend's arguments |
| Cached Gateway shortcut in CLI, `call`, `rpc`, or full MCP | Use `gateway__screen.record_status` with `{"reason":"Check recording state","args":{}}` |
| Compact MCP Gateway action | Ask `bloody_tools_help` for the shortcut name. Call `gateway__tool_call` with its `toolId`, `reason`, and `args`. |

Use a reason that describes the actual operation. Bloody Tools calls `tool_describe` before forwarding Gateway actions. With `cache_gateway`, a missing action or changed pack, risk, required permissions, summary, or input schema stops the call. Runtime approval depends on the live Gateway, its settings, and any active leases. Bloody Tools does not grant leases or approvals automatically.

If wildcard search returns 25 results, Bloody Tools queries each category advertised by the Gateway. It refuses to cache a full category page or a result set missing any of the first 25 actions. An uncategorized action beyond that first page can still be absent from the cache. For a registry without complete categories, leave `cache_gateway` off and use live search and description calls.

Repo Warden uses its launch directory as the default repository. Set `warden_workspace` to `true` to pass Bloody Tools' resolved root as Warden's `--repo` argument while using a separate trusted `cwd`. This requires `server_name` equal to `repo-warden` and `args` equal to `["mcp"]` or `["/absolute/path/to/cli.ts","mcp"]`. Keep the request's `repoPath` equal to that workspace. The option adds no Warden write flags. For a server with its own fixed repository list, omit `warden_workspace` and preserve its existing launch arguments.

## Lifecycle and trust boundaries

- Each configured name is `ALIAS__TOOL`. Use ASCII letters, numbers, underscores, periods, or hyphens. Avoid aliases starting with `bloody-tools`, double underscores in aliases, and leading or trailing underscores in aliases. The combined name must fit 128 bytes.
- A catalog accepts 1 to 16 servers, 128 total tools including shortcuts, and 512 KiB on disk. The [JSON complexity limit](commands.md#limits-and-exit-codes) also applies to the whole catalog and to each backend reply. Discovery checks cumulative schema size and accepts at most eight MCP pages per server. Reduce the allow list if indexing reaches a limit. If a Gateway category fills a search page, turn off action caching and use live search.
- The handshake verifies the server's reported name and allowed schemas. This is a compatibility check, not authentication. The backend validates its own arguments and enforces its own policy. A backend can read the files and use the network privileges available to its OS account.
- The top-level `max_live` setting accepts whole numbers from 1 to 8. It defaults to 1. At the limit, a call evicts an unused guess first, then the least recently used server if needed. Calls still run one at a time.
- Each server has its own `idle_ms` timer. It defaults to 5,000 ms and accepts up to 300,000 ms. Set it to 0 for a fresh server per call. That server counts toward the limit until the call ends. The default `timeout_ms` is 15,000 ms, including initialization for the first call. The valid timeout range is 50 to 300,000 ms.
- Managed programs close on idle, EOF, a protocol error, or timeout. Bloody Tools uses a job object on Windows and a process group on Linux and macOS to close helpers. Independent services, detached processes, and work already accepted elsewhere can outlive a call. Never assume that closing a session undoes a change.
- On Windows, Bloody Tools starts each managed child suspended with a hidden console, assigns its cleanup job, then resumes it. Ordinary console helpers inherit that hidden console. A backend that requests its own window can still show UI. Include the console host in your memory budget while the backend is active. On recent Windows versions, prepared backends can reuse one private, windowless console across switches. Bloody Tools releases it after idle shutdown. Other launch configurations keep separate hidden consoles.
- Backend errors stay visible. The CLI and JSON interfaces return backend content. MCP returns the original tool result. A lost reply can mean the operation ran. Bloody Tools marks that outcome as unknown and does not automatically repeat a delivered call.
- Session modes check each launch. A catalog inside the workspace root is refused. In read-only sessions a backend whose executable, Node compile cache, explicit working directory, or argument points into the workspace root is disabled with a warning that names it, and the check repeats before each call; writable sessions refuse the launch. `--trust-workspace-programs` skips these checks and cannot be combined with `--allow-write`. Without an explicit working directory the backend runs in the workspace root, and Bloody Tools cannot see modules loaded from there (for example `python -m`). Set an explicit working directory outside the workspace when a server takes plain words or data paths, because an argument matching a workspace entry can disable it. Bloody Tools does not parse short options with attached paths such as `-rPATH`; use `--opt PATH` or `--opt=PATH`. If the workspace is your home folder, put the catalog outside it with `--out` or the catalog is refused. Bloody Tools cannot infer every path a program may load from environment variables or configuration. Keep all dependencies and launch settings out of agent-writable locations.

A compact session keeps backend MCP names distinct for client approvals. The general `bloody_tools_run` command cannot call them. Backend integrations cover line-delimited stdio MCP tools. Direct HTTP, OAuth flows, interactive elicitation, and client sampling require a separate supported client.
