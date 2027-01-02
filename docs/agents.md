# Run Bloody Tools from an agent

Use one process per trusted workspace. Launch that process as a low-privilege user. Give it a specific project directory. Bloody Tools uses the current directory if you omit `--root`. Keep sensitive files outside it.

## Connect an MCP client

[Run `bloody-tools setup` in a terminal](setup.md) and paste the command for your client. Setup prints client entries for the tools you choose and leaves client settings alone. Agents can use the CLI with `--json`. Neither `setup` nor `switch` is available through MCP, RPC, or `call`.

[`bloody-tools switch`](switch.md) moves existing servers into Bloody Tools after the user confirms. An agent must not run it with `--yes` unless the person asked for it.

1. Choose `bloody-tools` on Linux or macOS, or `bloody-tools.exe` on Windows. Give the client an absolute executable path and an argument array.
2. Omit `--root` to follow the client's working directory. Set it to pin one project. Keep the default read-only native tools for the first run.
3. Start the session and run the client's tool discovery. A compact session lists `bloody_tools_help`, `bloody_tools_run`, and the available Blood data tools.

The [JSON client example](../examples/mcp.json) uses this structure.

```json
{
  "mcpServers": {
    "bloody-tools": {
      "command": "/opt/bloody-tools/bloody-tools",
      "args": ["mcp", "--root", "/srv/project"]
    }
  }
}
```

The [Codex example](../examples/codex.toml) gives the equivalent TOML settings. For a Windows path in JSON, use forward slashes such as `C:/Tools/Bloody Tools/bloody-tools.exe`. These files are examples. Unpacking Bloody Tools leaves your client unchanged.

Call `bloody_tools_help` with `{}` to list enabled tools or `{"query":"rg"}` to find the equivalent text search. Use `{"name":"grep"}` to get its input schema, the MCP tool to invoke in `via`, and sample `arguments`. In the unpacked directory, call `bloody_tools_run` with those arguments.

```json
{"tool":"grep","args":{"pattern":"timeout","path":"examples/events.jsonl","limit":5}}
```

The native result is JSON in the first MCP text block. With `mcp --full`, call `bloody_tools_grep` directly with `{"pattern":"timeout","path":"examples/events.jsonl","limit":5}`. Full mode advertises each enabled command with its schema. The two compact names are absent.

## Choose a read

If the prompt gives enough information, answer directly. Otherwise, use the narrowest call that can establish the answer. In compact mode, `bloody_tools_help` with `{"name":"bloody_tools_run"}` returns the field names and example `args` objects for each read command. The `jsonl` entry also shows how to count boolean values with `where` and `equals_json`. Ask by command name for types and limits. Add any outer fields required by the client's `bloody_tools_run` schema.

| Question | Command and arguments |
| --- | --- |
| Which files are here? | `ls` for one level or `find` with `glob` for a recursive search. |
| How large is it? | `stat` for one file or `du` for a directory's visible files. |
| How many lines? | `count` for all lines or `grep` with `pattern` and `count:true` for matching lines. Each matching line counts once. |
| Where is this text? | `grep` returns the line number. Set `context:1` for neighboring lines. Matching is literal unless `regex:true`. |
| What comes last? | `read` with `tail`. For the last nonblank line, expand the suffix if it contains only whitespace. |
| Which records qualify? | `jsonl` with `where` and `eq` for strings or `equals_json:"true"` for a boolean. Add `pointer` for a field or `count:true` for a total. |
| What changed? | `diff` with `left` and `right` for two files. |

Call enabled data tools such as `bloody_tools_csv` or `bloody_tools_markdown` directly. For Markdown section text, use `action:"section"` and the heading. See the [repeatable tool selection checks](tool-accuracy.md) for examples of scoring first calls.

## Enable additional capabilities

Set permissions in the launch arguments. An individual request cannot change them.

| Startup option | Added native MCP tools | Scope |
| --- | --- | --- |
| `--allow-git` | `bloody_tools_git` | Git status, log, and diff in a trusted checkout |
| `--allow-system` | `bloody_tools_health`, plus `bloody_tools_top` on Linux and Windows | CPU count and disk space. Linux and Windows also report memory and process names. |
| `--allow-write` | `bloody_tools_edit`, `bloody_tools_write` | File previews and applied changes inside the workspace |
| Bundled or `--blood DIR` | `bloody_tools_csv`, `bloody_tools_toml`, `bloody_tools_sort`, `bloody_tools_array`, `bloody_tools_fuzzy`, `bloody_tools_yaml`, `bloody_tools_markdown` | [Blood data tools](blood.md) present in a trusted directory |
| `--allow-browser` or `--browser FILE` | `bloody_tools_browse` | [Trusted pages](browser.md) with script execution and network access |
| `--firecrawl FILE` | `bloody_tools_scrape` | [One public page](scrape.md) with a separate Firecrawl Blood executable, no JavaScript, and cloud fallback off |

These names stay separate in compact mode so the client can ask for approval per tool. `bloody_tools_run` accepts only native workspace reads. The same startup options apply to `call` and `rpc`. Direct CLI commands need no session permissions. An explicit absolute path overrides the corresponding bundled programs.

A session rejects a catalog inside the workspace root. In read-only sessions it disables a backend whose program, compile cache, working directory, or argument points into the workspace root, names it on stderr, and checks again before each call; writable sessions reject the launch. Use `--trust-workspace-programs` only when the workspace contents are trusted, and never with `--allow-write`. A backend without a working directory runs in the workspace root, and Bloody Tools cannot see modules it loads from there, such as `python -m`. Set an explicit working directory outside the workspace when a server takes plain words or data paths, because an argument matching a workspace entry can disable it. Bloody Tools does not parse short options with attached paths such as `-rPATH`; use `--opt PATH` or `--opt=PATH`. If the workspace is your home folder, choose an output folder outside it with `--out`.

Keep requests in one session. With the default `max_live` of 1, group calls to each specialist. Switching servers or running a page or Blood data command closes the current specialist. Native file commands leave it open.

For frequent switches, raise [`max_live`](backends.md#lifecycle-and-trust-boundaries). Page and data commands then leave servers open too. This uses more memory while you work. Each server closes on its own idle timer. Use the [prepared Node profile](prepare.md) for Gateway and Warden or a [private compile cache](backends.md#speed-up-node-startup) for other Node programs.

Treat `--catalog` as an independent permission to start specialists. It can enable operations outside the workspace. Read [backend setup](backends.md) before adding it. Keep approvals enabled in your client. Never grant a blanket approval to an entire catalog.

## Record a session

Recording is off by default. To keep a local history, add `--record DIR` to the launch arguments for `mcp`, `rpc`, or `call`. Choose a private directory outside the workspace. Arguments, replies, and changed file contents can contain sensitive data.

```json
["mcp", "--root", "/srv/project", "--record", "/srv/history", "--record-max-bytes", "33554432"]
```

Recording grants no capabilities. Close the session before running a command that writes to the store. Use `bloody-tools replay list /srv/history` in a terminal to inspect calls. [Time-travel tool calls](time-travel.md) explains retry permissions and storage limits.

## Use JSON over stdin

For one request, use `bloody-tools call` and close stdin. For repeated calls, keep `bloody-tools rpc` open. Send one UTF-8 object per line, ending each with a newline. Bloody Tools flushes each response. Close stdin to release the session and all open servers.

On Linux, run the sample from the extracted directory.

```sh
./bloody-tools rpc < examples/requests.jsonl
printf '%s\n' '{"tool":"read","args":{"path":"examples/events.jsonl","start":2,"end":2}}' | ./bloody-tools call
```

On Windows, use PowerShell.

```powershell
Get-Content -Encoding UTF8 examples/requests.jsonl | .\bloody-tools.exe rpc
'{"tool":"health"}' | .\bloody-tools.exe call --allow-system
```

The [sample stream](../examples/requests.jsonl) asks for a schema, searches the fixture, then selects one log message. The last response has these values.

```json
{"id":3,"ok":true,"data":["queue timeout"],"truncated":false}
```

Use `{"tool":"help"}` to discover enabled commands. Add `"args":{"name":"read"}` for a schema and a sample `data.request`. File examples use the packaged `examples` directory. Adjust paths to the active workspace. Examples for `edit` and `write` only preview changes.

Send parameter names in snake_case. The optional `id` must be an integer or a string of at most 128 UTF-8 bytes. Requests run serially. A long scan or slow backend blocks the next request in that session.

## Handle partial results and failures

- Check `ok` on each JSON response. A healthy stream can contain individual tool errors. For MCP, check the JSON-RPC error or `result.isError` first.
- Check the scope before claiming a result is complete. A bounded `read` can return `truncated:false` and still cover only part of a file. For a regular file, `data.eof` means the result reaches the end. `data.complete` means it covers the whole file.
- When present, use `data.next_offset` as the next `offset` for a forward read. Drop line arguments, including `numbers`. A clipped tail loses earlier text. Increase `bytes` or select a different range. For a paged result use `next` as `skip`. A clipped diff or Git reply needs a narrower request or a larger budget.
- A `grep` hit can have `clipped:true` or `context_clipped:true` even on the last page. Use its line number to request the affected lines with `read`, `start` and `end`.
- Check `skipped` even on success. It counts entries or records omitted during a scan. Pagination reruns a query against current files. Changing the tree between requests can shift the results.
- If `error.outcome_unknown` is true, inspect the original system before retrying. A backend may have acted, a page may have sent requests, or a Windows replacement may have stopped partway through. For `recovery_required` or `backup_retained`, follow the [file recovery instructions](commands.md#changes).
- On a file `conflict`, let any active writer finish. Read the current version and preview the change again before applying it with the new digest.
- Stop the process to cancel a long native task. Bloody Tools handles one request at a time. An MCP session can also list and get [server prompts and resources](backends.md) when its catalog includes them. Client sampling and per-request cancellation are unavailable.
