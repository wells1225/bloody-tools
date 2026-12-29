# Brisk

**Blood inside. Rust outside.**

Brisk helps you and your coding agent find files, search logs, and read data in a project. One download includes everything you need to read tables, sort lines, and work with lists. You choose whether your agent can open web pages.

## Install and connect

1. Download [Brisk for your system](#try-the-packaged-executable). Check the checksum and unpack the whole archive outside your projects.
2. From the unpacked folder, run `.\brisk.exe setup` in PowerShell or `./brisk setup` on Linux or Mac. Press Enter to skip existing servers and leave browsing off.
3. Paste the printed command for Claude Code or Codex into the same shell. Restart your client in your project. Ask it to list files with Brisk.

[Anomaly](https://github.com/anomalyco/blood) makes the included `bcsv`, `btoml`, `bsort`, and `bjq` programs. [Context.dev](https://github.com/context-dot-dev/blood-browser) makes Blood Browser. The browser has had no security audit. Use it only with trusted pages.

Setup prints commands and leaves your settings alone. The command you paste registers Brisk for your user account. Each session uses the project folder your client starts it in. See [setup options](docs/setup.md) to pin one project or add tools from other servers.

## Install with a script

Download and inspect the installer for your system from the [0.5.0 release](https://github.com/wells1225/brisk/releases/tag/v0.5.0). It fetches the matching archive and checksum list, checks SHA-256, and prints the next command. It leaves your PATH, shell profile, and security settings alone.

On Windows x64, use PowerShell.

```powershell
.\install.ps1
& "$env:LOCALAPPDATA\Brisk\0.5.0\brisk.exe" setup
```

On Linux x86-64 or Apple Silicon, run these commands.

```sh
sh install.sh
"$HOME/.local/share/brisk/0.5.0/brisk" setup
```

If your system blocks a script, use the archive instructions below. For local testing before release, see [package checks](docs/build.md#assemble-and-test-a-release).

## Try the packaged executable

Choose the core archive for your system on the [0.5.0 release page](https://github.com/wells1225/brisk/releases/tag/v0.5.0). For Linux ARM64, [build from source](#build-and-verify).

| System | Core archive |
| --- | --- |
| Apple Silicon Mac | `brisk-0.5.0-macos-arm64.tar.gz` |
| Windows x64 | `brisk-0.5.0-windows-x64.zip` |
| Linux x86-64 | `brisk-0.5.0-linux-x86_64.tar.gz` |

Verify the archive's SHA-256 against `SHA256SUMS`, then unpack it in an empty folder. Run these commands from that folder. On Windows, use `.\brisk.exe` in place of `./brisk`.

The programs are not notarized by Apple or signed for Windows, so either system may block them or show a warning. On a Mac, read [Run Brisk on Apple Silicon](docs/apple-silicon.md) first.

```sh
./brisk --version
./brisk csv examples/latency.csv
./brisk grep timeout examples/events.jsonl
./brisk jsonl examples/events.jsonl /message --where /level --eq error --raw
./brisk health
```

The version command prints `brisk 0.5.0`. The CSV has three rows and two columns. The search finds line 2. The JSONL query prints `queue timeout`. The last command reports CPU count and disk space. Linux and Windows also report host memory.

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
| MCP client | `brisk mcp` | Two workspace tools and four Blood data tools |
| Client that requires a separate schema per tool | `brisk mcp --full` | One stdio session with individual names |
| Existing specialist tools | `brisk mcp --catalog /etc/brisk/catalog.json` | One open server by default. [Set `max_live`](docs/backends.md#lifecycle-and-trust-boundaries) to keep up to eight open until idle. |
| Tabular data, configuration, and sorting | `brisk mcp` | One session. Each utility exits after its reply |
| Trusted pages | `brisk mcp --allow-browser` | One session. The renderer exits after each page |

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

For manual configuration, see [Connect existing MCP tools](docs/backends.md) and the [sample server manifest](examples/servers.json). Gateway and Repo Warden also support a [prepared launch profile](docs/prepare.md). Brisk opens no network listener. The bundled [Blood data tools](docs/blood.md) and [Blood Browser](docs/browser.md) run on demand.

## Build and verify

From the source tree, run `cargo build --locked --release -j 2`. The native executable is in `target/release`. See [build and verification](docs/build.md) for the test commands and Linux targets. [Performance results](docs/performance.md) distinguish fresh launches, repeated requests, and idle memory.

## License and credits

Brisk is available under the [MIT license](LICENSE). It is written in Rust.

The bundled programs retain their upstream licenses and notices in `blood/upstream`. Keep that directory with the programs.
