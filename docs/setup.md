# Connect Brisk to your agent

Run `brisk setup` with Brisk 0.5.0. You can start with no other servers. Press Enter to leave Blood Browser off. It has had no security audit. Allow it only for trusted pages. The four bundled data tools work immediately.

Paste **one** printed command into PowerShell on Windows or a POSIX shell on Linux or Mac. Restart Claude Code or Codex in your project. Setup itself never edits client settings. The command registers Brisk for your user account. If you already have a Brisk entry, update it with the JSON or TOML from `brisk setup --json`. Setup prints both entries when it writes a catalog.

By default, Brisk uses the working directory the client gives the server. Claude Code starts it in the project and Codex uses the thread directory. Every request stays relative to that one root. For a client with a different working directory, use `brisk setup --root DIR` to pin a project. That path then applies in every session using this entry.

## Choose tools in a terminal

1. Run `brisk setup`. Check the workspace on the first line. To discover project-specific tools, start setup from that project. Check each server's source, alias, and status. Listing starts no programs.
2. Enter the numbers of servers you trust. Brisk starts each selected server to read its identity and tools. A package launcher such as `npx` may download and run code.
3. Enter tool numbers for each server. Use a list or range such as `1,3-5`. Press Enter to skip. There is no select-all word. Servers provide their own descriptions and hints. A read-only hint does not enforce read-only access.
4. Choose whether to allow browsing. Check the selection and output directory. Confirm to write the manifest. Brisk starts the selected servers again to [index the approved tools](backends.md) and verify their identities.

Setup never changes client settings. Finish the switch in this order.

1. Paste the command for your client or merge the printed JSON or TOML entry into your client settings. [Set the listed environment variables](#protect-credentials-and-output).
2. Check that you can call a selected tool through Brisk. Tool names use `alias__tool`.
3. Keep a private copy of the original entries and their values. Then remove those entries from the client. You save memory only once the client stops launching those servers itself.

Setup sets `max_live` to the number of servers you chose, up to four. For one server it omits the setting. Keeping servers open makes switching faster and uses more memory while you work. Each server closes after its idle time. Only Brisk remains when all servers are idle.

For the least memory use, set `"max_live": 1` beside `"version": 1` in the manifest and [re-index](backends.md#build-and-inspect-the-catalog). Brisk then closes the current server before starting another. A server that keeps a login or an open page between calls is a poor fit.

## Use scripts or agents

Use the same root and source flags on each run. Replace the sample names with aliases and tool names from the output.

```sh
brisk setup --json
brisk setup --inspect docs --inspect issues --json
brisk setup --pick docs=search,read --pick issues=list --json
```

Use `brisk setup --allow-browser` to include the bundled browser without a browser prompt. `--browser FILE` selects another engine. `--blood DIR` overrides the data directory. Explicit paths must be absolute.

Listing never prompts with `--json` or when either input or output is redirected. `--inspect` starts only the named servers. `--pick` needs explicit tool names and writes without a prompt. Setup runs only on the CLI.

Check `root` for the resolved workspace and `notices` for missing or malformed sources. Each row in `servers` gives the alias, original names and sources, and status. Identical launch settings share an alias. Different launches with the same name get numbered aliases. `start_ms` measures startup through tool discovery.

A failed probe does not prevent later probes. If any selection fails, setup exits nonzero. Successful selections can still produce a complete pair. Check `written` for the newest paths and client entries. Without a new catalog, `standalone` holds the entries. Both include `claude_command` and `codex_command`. If indexing fails, setup removes the new manifest and keeps earlier pairs.

## Choose sources

- Claude Code uses `~/.claude.json`, or `.claude.json` under `CLAUDE_CONFIG_DIR`. Brisk reads user-level `mcpServers` and the project entry for the resolved workspace.
- Codex uses `~/.codex/config.toml`, or `config.toml` under `CODEX_HOME`. Brisk reads `mcp_servers` and skips disabled entries. It accepts local `env_vars` names and tables. Servers that need remote variables are skipped.
- Add `--from FILE` for a JSON file with a top-level `mcpServers` object. You can repeat the flag. This works with Cursor and Claude Desktop. Brisk reports a workspace `.mcp.json` without reading it. Review it before passing `--from .mcp.json`.

Each source can be up to 8 MiB. Brisk supports local stdio servers. Use absolute command paths or names on a trusted PATH. Set an absolute working directory if the server needs one. Otherwise Brisk starts it in the workspace.

On Windows the launcher must be an `.exe`. Brisk converts `npx`, `npx.cmd`, and `cmd /c npx` to the same installation's `node.exe` and `npx-cli.js`. It never launches through `cmd.exe`. For `npx` and `uvx`, the timeout and idle time are both 60 seconds. Other servers use a 15-second timeout and a 5-second idle time.

## Protect credentials and output

Brisk imports environment variable names into `pass_env`. It ignores the values and headers in client files. If startup fails, check for missing variables in the environment that launches Brisk.

- In Claude Code, replace each `env` placeholder with the original value. Omit names that Claude Code already inherits.
- In Codex, keep names in `env_vars` only when those variables exist where Codex runs. Copy values from original `env` tables into `[mcp_servers.brisk.env]`. Remove those names from `env_vars`.

Review arguments before setup. The manifest and catalog store them. Brisk skips unresolved `${...}` references in commands and arguments. It also skips arguments with common secret flags, assignments, key prefixes, or credentials in URLs. This check is best effort. Keep secrets out of arguments and tool schemas.

Choose a trusted directory outside the workspace with `--out DIR`. The default is `%LOCALAPPDATA%\Brisk` on Windows. Elsewhere Brisk uses `$XDG_CONFIG_HOME/brisk` or `~/.config/brisk`. On Unix, new directories and files are private to your user.

Each confirmed selection writes a numbered pair such as `manifest-1.json` and `catalog-1.json`. Brisk never overwrites an existing pair. For advanced settings or servers without client entries, [prepare a manifest manually](backends.md#prepare-a-trusted-manifest).

## Add or change a server later

Setup cannot rediscover entries you removed. To keep your existing choices, edit the newest manifest, then run `brisk index` with a new catalog path. For example, run this in the output directory with your project's absolute path.

```sh
brisk --root /path/to/project index manifest-1.json catalog-2.json
```

You can also run `brisk setup --from saved.json` with a private copy of the original JSON `mcpServers` object under its top-level key. Select every tool you want in the new catalog. For a saved Codex TOML file, use the manifest method.

Update the client's `--catalog` path and environment settings. Restart the client and check the new tools.
