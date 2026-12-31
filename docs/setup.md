# Connect Bloody Tools to your agent

Run `bloody-tools setup` in your project. Your agent can keep every connected tool server running. Bloody Tools starts the servers you choose on demand and closes them when idle. Keep servers that need a login or an open page between calls connected directly.

Use `bloody-tools setup` to add new servers or choose Bloody Tools' included versions. Setup prints commands for you to paste and leaves your client settings alone.

If Claude Code or Codex already lists your servers, [run `bloody-tools switch`](switch.md) to move them into Bloody Tools after you confirm. Run `bloody-tools switch --undo` to put them back.

If you have no other servers, paste the printed command for Claude Code or Codex. Restart your client and ask it to list the project files with Bloody Tools. The [bundled Blood tools](blood.md) work immediately.

By default, Bloody Tools uses the working directory the client gives the server. Claude Code starts it in the project and Codex uses the thread directory. Every request stays relative to that one root. For a client with a different working directory, use `bloody-tools setup --root DIR` to pin a project. That path then applies in every session using this entry.

## Popular servers checked with Bloody Tools on Windows

On 29 December 2026, each of these answered a call, closed after about a minute without one, and answered again with Bloody Tools 0.5.0.

| Server | Package | Tool called |
| --- | --- | --- |
| Filesystem | `@modelcontextprotocol/server-filesystem` | `read_text_file` |
| Context7 | `@upstash/context7-mcp` | `resolve-library-id` |
| Memory | `@modelcontextprotocol/server-memory` | `create_entities`, `read_graph` |
| Fetch | `mcp-server-fetch` | `fetch` |
| Git | `mcp-server-git` | `git_log` |
| Time | `mcp-server-time` | `get_current_time` |
| Sequential Thinking | `@modelcontextprotocol/server-sequential-thinking` | `sequentialthinking` |
| Chrome DevTools | `chrome-devtools-mcp` | `list_pages` |
| Playwright | `@playwright/mcp` | `browser_navigate` |

The two browser servers ran headless with a temporary profile on a PC with Google Chrome installed. Setup closes each `npx` or `uvx` server after about a minute without a call, so an open browser page is lost then. If you need a page to stay open between calls, keep that server connected directly.

## Included Memory, Sequential Thinking, and Time tools

Bloody Tools includes three standalone Blood servers (built with [Blood](https://github.com/anomalyco/blood) by Anomaly) that need no Node.js or Python:

| Tool | Alias | Replaces | Guide |
| --- | --- | --- | --- |
| Memory | `memory` | `npx [-y] @modelcontextprotocol/server-memory[@version]` | [docs/memory.md](memory.md) |
| Sequential Thinking | `sequential-thinking` | `npx [-y] @modelcontextprotocol/server-sequential-thinking[@version]` | [docs/thinking.md](thinking.md) |
| Time | `time` | `uvx mcp-server-time[==version]` or `python`/`python3`/`py -m mcp_server_time` (optional `--local-timezone NAME`) | [docs/time.md](time.md) |

- **When you do not have the official server:** setup adds one row per included program at the end of the numbered list. Picking it works like any other server (including `--inspect` and `--pick` in `--json` mode).
- **When you already have a matching official entry:** setup omits the extra row and asks once in a terminal whether to use Bloody Tools' included program instead (default `N`, keeping the official server). In scripts, pass `--own-tools` with `--inspect` or `--pick` to switch matching entries while keeping their aliases, tool names, and forwarded environment variable names.
- **Memory notes safety:** if `MEMORY_FILE_PATH` is named in your entry, Bloody Tools forwards that variable name without adding `--file` (if it is set only in client settings, set it in the same terminal before running setup). Otherwise Bloody Tools stores notes outside Bloody Tools' folders (`%LOCALAPPDATA%\bloody-tools-memory\memory.jsonl` on Windows; `$XDG_DATA_HOME/bloody-tools-memory/memory.jsonl` or `~/.local/share/bloody-tools-memory/memory.jsonl` on Linux and macOS). When switching an `npx` Memory entry without `MEMORY_FILE_PATH`, setup checks npm's default `_npx` cache and copies a single existing `memory.jsonl` only after your final confirmation, leaving the original intact (or reuses the default file when both are identical). If it finds a legacy `memory.json`, multiple notes files, differing files at both paths, or a custom/unreadable npm cache (via `npm_config_cache`, `npm_config_userconfig`, user `.npmrc`, or entry/workspace `.npmrc`), it keeps the official server and lists the paths so you can pick with `MEMORY_FILE_PATH`. If a custom npm cache is set only in npm's global `npmrc`, set `MEMORY_FILE_PATH` explicitly. Remove the old official Memory entry soon after switching so later notes are not written to the old file.
- **Time `--local-timezone`:** passed through unchanged; if `bloody-tools-time` rejects the timezone name, setup says so and keeps the official server.

## Choose tools in a terminal

1. Check the numbered servers and the workspace. Setup lists unsupported servers separately with a reason. Listing starts no programs.
2. Enter the numbers of servers you trust. Bloody Tools starts each one in the current folder to list its tools, so use a folder you trust. A package launcher such as `npx` may download and run code.
3. Choose which tools your agent may use through Bloody Tools. At either question, enter a list such as `1,3-5`, use the full range shown for all, or press Enter to skip. Servers supply their own descriptions and hints. A read-only hint does not enforce read-only access.
4. Press Enter to leave Blood Browser off. It has had no security audit. Allow it only for trusted pages.
5. Check the selection and output directory. Confirm with `y`. Bloody Tools starts the selected servers again to [index the approved tools](backends.md) and verify their identities.

## Move the selected tools

Setup never edits client settings. Run the printed commands in PowerShell on Windows or a POSIX shell on Linux or Mac.

1. **Connect Bloody Tools.** Replace each `REPLACE_ME` with the value from the original entry before pasting your client's commands. Your shell may save the command in its history. To [edit settings instead](#protect-credentials-and-output), use `--json`. If Bloody Tools is already connected, save its entry first, including its own variables. Run the remove command followed by the add command. The new catalog replaces the old one.
2. **Restart and test.** Give your agent the printed request. It names one tool from each server you chose. If a tool fails, check the Bloody Tools entry for an unchanged `REPLACE_ME`.
3. **Free memory.** Save a private copy of the original entries, including environment values, headers, and tokens. In the client you tested, remove only the servers whose tool worked. Restart it so it stops launching those originals.

Claude Code uses `claude mcp remove --scope user NAME` for user entries. In the project folder, use `--scope local` for local entries and `--scope project` for the project's reviewed `.mcp.json`. Codex uses `codex mcp remove NAME`. For another JSON file, merge the printed Bloody Tools entry and remove the selected originals from the file setup names.

Setup sets `max_live` to the number of servers you chose, up to four. For one server it omits the setting. Keeping servers open makes switching faster and uses more memory while you work. Each server closes after its idle time. Only Bloody Tools remains when all servers are idle.

For the least memory use, set `"max_live": 1` beside `"version": 1` in the manifest and [re-index](backends.md#build-and-inspect-the-catalog). Bloody Tools then closes the current server before starting another.

## Use scripts or agents

Use the same root and source flags on each run. Replace the sample names with aliases and tool names from the output.

```sh
bloody-tools setup --json
bloody-tools setup --inspect docs --inspect issues --json
bloody-tools setup --pick docs=search,read --pick issues=list --json
```

Use `bloody-tools setup --allow-browser` to include the bundled browser without a browser prompt. `--browser FILE` selects another engine. `--blood DIR` overrides the data directory. Explicit paths must be absolute.

Listing never prompts with `--json` or when either input or output is redirected. `--inspect` starts only the named servers. `--pick` needs explicit tool names and writes without a prompt. Setup runs only on the CLI.

Check `root` for the resolved workspace and `notices` for missing or malformed sources. Each row in `servers` gives the alias, original names and sources, and status. Identical launch settings share an alias. Different launches with the same name get numbered aliases. `start_ms` measures startup through tool discovery.

A failed probe does not prevent later probes. If any selection fails, setup exits nonzero. Successful selections can still produce a complete pair. Check `written` for the newest paths and client entries. Without a new catalog, `standalone` holds the entries. Both include `claude_command` and `codex_command`. Check `warnings`, `claude_remove`, and `codex_remove` before replacing an existing entry. If indexing fails, setup removes the new manifest and keeps earlier pairs.

## Choose sources

- Claude Code uses `~/.claude.json`, or `.claude.json` under `CLAUDE_CONFIG_DIR`. Bloody Tools reads user-level `mcpServers` and local entries under `projects` for the resolved workspace.
- Codex uses `~/.codex/config.toml`, or `config.toml` under `CODEX_HOME`. Bloody Tools reads `mcp_servers` and skips disabled entries. It accepts local `env_vars` names and tables. Servers that need remote variables are skipped.
- Add `--from FILE` for a JSON file with a top-level `mcpServers` object. You can repeat the flag. This works with Cursor and Claude Desktop. Bloody Tools reports a workspace `.mcp.json` without reading it. Review it before passing `--from .mcp.json`.

Each source can be up to 8 MiB. Bloody Tools supports local stdio servers. Use absolute command paths or names on a trusted PATH. Set an absolute working directory if the server needs one. Otherwise Bloody Tools starts it in the workspace. Bloody Tools leaves a server out of the catalog and names it when its program, compile cache, working directory, or any argument points into the workspace, because sessions reject workspace programs unless started with `--trust-workspace-programs`.

On Windows the launcher must be an `.exe`. Bloody Tools converts `npx`, `npx.cmd`, and `cmd /c npx` to the same installation's `node.exe` and `npx-cli.js`. It never launches through `cmd.exe`. For `npx` and `uvx`, the timeout and idle time are both 60 seconds. Other servers use a 15-second timeout and a 5-second idle time.

## Protect credentials and output

Use `--json` with your picks for the JSON and TOML entries. Bloody Tools imports environment variable names into `pass_env`. It ignores the values and headers in client files. If startup fails, check for missing variables in the environment that launches Bloody Tools.

- In Claude Code, replace each `env` placeholder with the original value. Omit names that Claude Code already inherits.
- The Codex add command saves the current values of forwarded variables. To keep forwarding them, edit the file and keep names in `env_vars` only when those variables exist where Codex runs. Copy values from original `env` tables into `[mcp_servers.bloody-tools.env]`. Remove those names from `env_vars`.

Review arguments before setup. The manifest and catalog store them. Bloody Tools skips unresolved `${...}` references in commands and arguments. It also skips arguments with common secret flags, assignments, key prefixes, or credentials in URLs. This check is best effort. Keep secrets out of arguments and tool schemas.

Choose a trusted directory outside the workspace with `--out DIR`. The default is `%LOCALAPPDATA%\Bloody Tools` on Windows. Elsewhere Bloody Tools uses `$XDG_CONFIG_HOME/bloody-tools` or `~/.config/bloody-tools`. On Unix, new directories and files are private to your user. If the workspace is your home folder, choose an output folder outside it, because sessions refuse a catalog inside the workspace.

Each confirmed selection writes a numbered pair such as `manifest-1.json` and `catalog-1.json`. Bloody Tools never overwrites an existing pair. For advanced settings or servers without client entries, [prepare a manifest manually](backends.md#prepare-a-trusted-manifest).

## Add or change a server later

Setup cannot rediscover entries you removed. To keep your existing choices, edit the newest manifest, then run `bloody-tools index` with a new catalog path. For example, run this in the output directory with your project's absolute path.

```sh
bloody-tools --root /path/to/project index manifest-1.json catalog-2.json
```

You can also run `bloody-tools setup --from saved.json` with a private copy of the original JSON `mcpServers` object under its top-level key. Select every tool you want in the new catalog. For a saved Codex TOML file, use the manifest method.

Update the client's `--catalog` path and environment settings. Restart the client and check the new tools.
