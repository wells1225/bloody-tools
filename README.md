# Brisk

Brisk runs your existing local MCP tools on demand. One Rust executable lists the tools you choose and starts each server on its first call. Brisk also searches code, reads logs, edits files, and queries JSON without a server.

## Connect your MCP servers

1. [Download Brisk 0.4.0](https://github.com/wells1225/brisk/releases/tag/v0.4.0). [Verify and unpack the core](#try-the-packaged-executable) in a trusted folder.
2. In your project, run `brisk setup` in a terminal. Use the full path to the executable if it is outside your `PATH`.
3. Choose trusted servers from Claude Code or Codex, select the tools you want, and confirm. A launcher such as `npx` can download and run code.
4. Copy the printed entry into your client, restore any required environment variables, and test a tool. Back up the original entries before removing them to free memory.

Setup leaves your client settings unchanged. See [setup options](docs/setup.md) for other clients, scripts, and updates.

With these settings, Brisk keeps up to four chosen servers open for [faster switching](docs/performance.md). Each closes after its idle time. Keep servers that need a persistent login or an open page connected directly.

## Try the packaged executable

Choose the core archive for your system on the [0.4.0 release page](https://github.com/wells1225/brisk/releases/tag/v0.4.0). For Linux ARM64, [build from source](#build-and-verify).

| System | Core archive |
| --- | --- |
| Apple Silicon Mac | `brisk-0.4.0-macos-arm64.tar.gz` |
| Windows x64 | `brisk-0.4.0-windows-x64.zip` |
| Linux x86-64 | `brisk-0.4.0-linux-x86_64.tar.gz` |

Verify the archive's SHA-256 against `SHA256SUMS`, then unpack it in an empty folder. Run these commands from that folder. On Windows, use `.\brisk.exe` in place of `./brisk`.

The programs are not notarized by Apple or signed for Windows, so either system may block them or show a warning. On a Mac, read [Run Brisk on Apple Silicon](docs/apple-silicon.md) first.

```sh
./brisk --version
./brisk grep timeout examples/events.jsonl
./brisk jsonl examples/events.jsonl /message --where /level --eq error --raw
./brisk health
```

The version command prints `brisk 0.4.0`. The search finds line 2. The JSONL query prints `queue timeout`. The last command reports CPU count and disk space. Linux and Windows also report host memory.

For an existing project, pass the root once. Paths inside a request are relative to that directory.

```sh
./brisk --root /srv/project find "*.rs" --limit 10
./brisk --root /srv/project --json grep TODO --glob "*.rs"
./brisk help grep
./brisk tools memory
./brisk tools rg
./brisk tools jq
```

## Pick an agent interface

| Use case | Command | What stays running |
| --- | --- | --- |
| One shell operation | `brisk --json read src/main.rs` | Nothing after the reply |
| One JSON request | `brisk call` | Nothing after stdin closes |
| Repeated JSON requests | `brisk rpc` | One process until EOF |
| MCP client | `brisk mcp` | One stdio session with two default tools |
| Client that requires a separate schema per tool | `brisk mcp --full` | One stdio session with individual names |
| Existing specialist tools | `brisk mcp --catalog /etc/brisk/catalog.json` | One open server by default. [Set `max_live`](docs/backends.md#lifecycle-and-trust-boundaries) to keep up to eight open until idle. |
| Tabular data, configuration, and sorting | `brisk mcp --blood /opt/brisk/blood-data` | One session. Each utility exits after its reply |
| Trusted pages | `brisk mcp --browser /opt/brisk/blood-browser` | One session. The renderer exits after each page |

Start with [the agent setup guide](docs/agents.md). The [sample request stream](examples/requests.jsonl) works from this folder. A session starts with workspace reads enabled. Add native Git, host metrics, and changes separately. An optional catalog grants additional powers independently of these flags.

## What Brisk can replace

| Work | Brisk commands | Runtime needed |
| --- | --- | --- |
| Directory listings, file search, text search, and size rankings | `ls`, `find`, `grep`, `du` | Brisk alone |
| File ranges, log tails, metadata, counts, and digests | `read`, `stat`, `count`, `hash` | Brisk alone |
| JSON paths, log filtering, and record counts | `json`, `jsonl` | Brisk alone |
| File comparisons and exact changes | `diff`, `edit`, `write` | Brisk alone |
| CPU count and disk space | `health` | Brisk alone |
| Host memory and process snapshots | `health`, `top` | Brisk on Linux or Windows |
| Repository status, diffs, and history | `git` | Git on PATH |
| CSV, TSV, TOML, line sorting, and JSON arrays | `csv`, `toml`, `sort`, `array` | [Blood utilities](docs/blood.md) on demand |
| Rendered text, HTML, Markdown, links, metadata, and PNG screenshots | `browse` | [Blood Browser](docs/browser.md) on demand |
| [T3 Tool Gateway](https://github.com/wells1225/t3-tool-gateway), [Repo Warden](https://github.com/wells1225/warden), and other stdio MCP workflows | `setup`, `index`, `--catalog` | The approved backend and its runtime on demand |

If you know the old command, search for it with `brisk tools`. For example, `brisk tools rg` finds `grep`. Then use `brisk help grep` for Brisk's own arguments. See [the command reference](docs/commands.md) for limits and differences from shell tools.

For manual configuration, see [Connect existing MCP tools](docs/backends.md) and the [sample server manifest](examples/servers.json). Gateway and Repo Warden also support a [prepared launch profile](docs/prepare.md). Brisk opens no network listener. The optional [Blood data tools](docs/blood.md) and [Blood Browser](docs/browser.md) run separately. The core needs no Blood installation.

## Build and verify

From the source tree, run `cargo build --locked --release -j 2`. The native executable is in `target/release`. See [build and verification](docs/build.md) for the test commands and Linux targets. [Performance results](docs/performance.md) distinguish fresh launches, repeated requests, and idle memory.

## License and credits

Brisk is available under the [MIT license](LICENSE). It is written in Rust.

The optional Blood programs are separate projects under their own licenses. `bcsv`, `btoml`, `bsort` and `bjq` come from [Anomaly](https://github.com/anomalyco/blood). [Blood Browser](https://github.com/context-dot-dev/blood-browser) comes from Context.dev.
