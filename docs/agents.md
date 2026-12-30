# Run Brisk from an agent

Use one process per trusted workspace. Launch that process as a low-privilege user. Give it a specific project directory. Brisk uses the current directory if you omit `--root`. Keep sensitive files outside it.

## Connect an MCP client

[Run `brisk setup` in a terminal](setup.md) and paste the command for your client. Setup prints client entries for the tools you choose and leaves client settings alone. Agents can use the CLI with `--json`. Neither `setup` nor `switch` is available through MCP, RPC, or `call`.

[`brisk switch`](switch.md) moves existing servers into Brisk after the user confirms. An agent must not run it with `--yes` unless the person asked for it.

1. Choose `brisk` on Linux or macOS, or `brisk.exe` on Windows. Give the client an absolute executable path and an argument array.
2. Omit `--root` to follow the client's working directory. Set it to pin one project. Keep the default read-only native tools for the first run.
3. Start the session and run the client's tool discovery. A compact session lists `brisk_help`, `brisk_run`, and the available Blood data tools.

The [JSON client example](../examples/mcp.json) uses this structure.

```json
{
  "mcpServers": {
    "brisk": {
      "command": "/opt/brisk/brisk",
      "args": ["mcp", "--root", "/srv/project"]
    }
  }
}
```

The [Codex example](../examples/codex.toml) gives the equivalent TOML settings. For a Windows path in JSON, use forward slashes such as `C:/Tools/Brisk/brisk.exe`. These files are examples. Unpacking Brisk leaves your client unchanged.

Call `brisk_help` with `{}` to list enabled tools or `{"query":"rg"}` to find the equivalent text search. Use `{"name":"grep"}` to get its input schema, the MCP tool to invoke in `via`, and sample `arguments`. In the unpacked directory, call `brisk_run` with those arguments.

```json
{"tool":"grep","args":{"pattern":"timeout","path":"examples/events.jsonl","limit":5}}
```

The native result is JSON in the first MCP text block. With `mcp --full`, call `brisk_grep` directly with `{"pattern":"timeout","path":"examples/events.jsonl","limit":5}`. Full mode advertises each enabled command with its schema. The two compact names are absent.

## Enable additional capabilities

Set permissions in the launch arguments. An individual request cannot change them.

| Startup option | Added native MCP tools | Scope |
| --- | --- | --- |
| `--allow-git` | `brisk_git` | Git status, log, and diff in a trusted checkout |
| `--allow-system` | `brisk_health`, plus `brisk_top` on Linux and Windows | CPU count and disk space. Linux and Windows also report memory and process names. |
| `--allow-write` | `brisk_edit`, `brisk_write` | File previews and applied changes inside the workspace |
| Bundled or `--blood DIR` | `brisk_csv`, `brisk_toml`, `brisk_sort`, `brisk_array`, `brisk_fuzzy`, `brisk_yaml`, `brisk_markdown` | [Blood data tools](blood.md) present in a trusted directory |
| `--allow-browser` or `--browser FILE` | `brisk_browse` | [Trusted pages](browser.md) with script execution and network access |
| `--firecrawl FILE` | `brisk_scrape` | [One public page](scrape.md) with a separate Firecrawl Blood executable, no JavaScript, and cloud fallback off |

These names stay separate in compact mode so the client can ask for approval per tool. `brisk_run` accepts only native workspace reads. The same startup options apply to `call` and `rpc`. Direct CLI commands need no session permissions. An explicit absolute path overrides the corresponding bundled programs.

A session rejects a catalog inside the workspace root. In read-only sessions it disables a backend whose program, compile cache, working directory, or argument points into the workspace root, names it on stderr, and checks again before each call; writable sessions reject the launch. Use `--trust-workspace-programs` only when the workspace contents are trusted, and never with `--allow-write`. A backend without a working directory runs in the workspace root, and Brisk cannot see modules it loads from there, such as `python -m`. Set an explicit working directory outside the workspace when a server takes plain words or data paths, because an argument matching a workspace entry can disable it. Brisk does not parse short options with attached paths such as `-rPATH`; use `--opt PATH` or `--opt=PATH`. If the workspace is your home folder, choose an output folder outside it with `--out`.

Keep requests in one session. With the default `max_live` of 1, group calls to each specialist. Switching servers or running a page or Blood data command closes the current specialist. Native file commands leave it open.

For frequent switches, raise [`max_live`](backends.md#lifecycle-and-trust-boundaries). Page and data commands then leave servers open too. This uses more memory while you work. Each server closes on its own idle timer. Use the [prepared Node profile](prepare.md) for Gateway and Warden or a [private compile cache](backends.md#speed-up-node-startup) for other Node programs.

Treat `--catalog` as an independent permission to start specialists. It can enable operations outside the workspace. Read [backend setup](backends.md) before adding it. Keep approvals enabled in your client. Never grant a blanket approval to an entire catalog.

## Use JSON over stdin

For one request, use `brisk call` and close stdin. For repeated calls, keep `brisk rpc` open. Send one UTF-8 object per line, ending each with a newline. Brisk flushes each response. Close stdin to release the session and all open servers.

On Linux, run the sample from the extracted directory.

```sh
./brisk rpc < examples/requests.jsonl
printf '%s\n' '{"tool":"read","args":{"path":"examples/events.jsonl","start":2,"end":2}}' | ./brisk call
```

On Windows, use PowerShell.

```powershell
Get-Content -Encoding UTF8 examples/requests.jsonl | .\brisk.exe rpc
'{"tool":"health"}' | .\brisk.exe call --allow-system
```

The [sample stream](../examples/requests.jsonl) asks for a schema, searches the fixture, then selects one log message. The last response has these values.

```json
{"id":3,"ok":true,"data":["queue timeout"],"truncated":false}
```

Use `{"tool":"help"}` to discover enabled commands. Add `"args":{"name":"read"}` for a schema and a sample `data.request`. File examples use the packaged `examples` directory. Adjust paths to the active workspace. Examples for `edit` and `write` only preview changes.

Send parameter names in snake_case. The optional `id` must be an integer or a string of at most 128 UTF-8 bytes. Requests run serially. A long scan or slow backend blocks the next request in that session.

## Handle partial results and failures

- Check `ok` on each JSON response. A healthy stream can contain individual tool errors. For MCP, check the JSON-RPC error or `result.isError` first.
- If `truncated` is true, use `next` as `skip` for a page, or `data.next_offset` as `offset` for a read. Drop line-range arguments before resuming by byte offset. A clipped diff or Git reply needs a narrower request or a larger budget.
- Check `skipped` even on success. It counts entries or records omitted during a scan. Pagination reruns a query against current files. Changing the tree between requests can shift the results.
- If `error.outcome_unknown` is true, inspect the original system before retrying. A backend may have acted, a page may have sent requests, or a Windows replacement may have stopped partway through. For `recovery_required` or `backup_retained`, follow the [file recovery instructions](commands.md#changes).
- On a file `conflict`, let any active writer finish. Read the current version and preview the change again before applying it with the new digest.
- Stop the process to cancel a long native task. Brisk handles one request at a time. An MCP session can also list and get [server prompts and resources](backends.md) when its catalog includes them. Client sampling and per-request cancellation are unavailable.
