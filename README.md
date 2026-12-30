# Brisk

**Blood inside. Rust outside.**

AI coding agents keep every connected tool server running. Brisk opens a server when your agent needs it and closes it when idle. You also get fast tools for finding files, searching text, and working with data.

[On Windows 11 with two example `npx` servers](docs/performance.md#two-servers-launched-with-npx), median private memory one minute after listing tools was 259.6 MiB for the direct connections and 2.04 MiB for Brisk and its console host.

## Downloads

[Brisk 0.6.0](https://github.com/wells1225/brisk/releases/tag/v0.6.0) is the latest release. Each archive includes Brisk, the Blood data tools, and Blood Browser.

| System | Portable archive | Installer |
| --- | --- | --- |
| Windows x64 | [Download ZIP](https://github.com/wells1225/brisk/releases/download/v0.6.0/brisk-0.6.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/brisk/releases/download/v0.6.0/install.ps1) |
| Apple Silicon, macOS 15 or later | [Download tar.gz](https://github.com/wells1225/brisk/releases/download/v0.6.0/brisk-0.6.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/brisk/releases/download/v0.6.0/install.sh) |
| Linux x86-64 | [Download tar.gz](https://github.com/wells1225/brisk/releases/download/v0.6.0/brisk-0.6.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/brisk/releases/download/v0.6.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/brisk/releases/download/v0.6.0/SHA256SUMS) · [0.6.0 source ZIP](https://github.com/wells1225/brisk/archive/refs/tags/v0.6.0.zip) · [All downloads and older versions](docs/downloads.md)

New in 0.6.0, [`brisk switch`](docs/switch.md) moves compatible Claude Code and Codex servers into Brisk. You can also use the included [Memory](docs/memory.md), [Thinking](docs/thinking.md), and [Time](docs/time.md) servers.

## Install

### With your agent

Copy this request into your agent's chat.

> Install Brisk from https://github.com/wells1225/brisk/releases/latest. Verify the archive for my system against `SHA256SUMS`, unpack it, and run `brisk setup --json`. Keep any existing memory setup unchanged. Otherwise, ask me here once, "Enable Brisk Memory? I can save notes on this computer and use them across sessions and projects." Unless I say yes, finish with Memory off.

The download includes [Memory](docs/memory.md#how-to-turn-it-on). You can enable it later without downloading Brisk again. [Setup for agents](docs/setup.md#use-scripts-or-agents) explains how to select individual tools.

### In a terminal

Run the command for your system to install the latest release.

**Windows x64** (PowerShell)

```powershell
irm https://github.com/wells1225/brisk/releases/latest/download/install.ps1 | iex
```

**Apple Silicon Mac or Linux x86-64**

```sh
curl -fsSL https://github.com/wells1225/brisk/releases/latest/download/install.sh | sh
```

The installer checks the archive's SHA-256 and starts [setup](docs/setup.md). Setup leaves your client settings alone.

## Move the tools you already use

In a project you trust, run [`brisk switch`](docs/switch.md) to see which Claude Code and Codex servers can move. After you confirm, Brisk starts and checks the servers, backs up your settings, and moves the compatible entries. Run `brisk switch --undo` to restore the previous settings.

To choose individual tools and apply the settings yourself, run `brisk setup`.

1. Enter the numbers of servers you trust. Brisk starts them to list their tools.
2. Choose which tools your agent may use. Use the range shown for all or press Enter to skip.
3. Confirm your choices. Replace each `REPLACE_ME` with the value from the original entry before pasting your client's commands. To keep values out of shell history, use `--json` and edit the settings file instead.
4. Restart your client and give your agent the printed request to test one tool from each server.
5. Save a private copy of the originals. Remove only the servers whose tool worked.

## Try it with your agent

> Use Brisk to list the files in this project. Which file should I read first?

## Other ways to install

For a manual install, [download the archive](#downloads) and [check its SHA-256](docs/downloads.md#verify-a-download). Unpack the whole archive into an empty folder. Run `.\brisk.exe setup` in PowerShell or `./brisk setup` on Mac or Linux from that folder. The files are unsigned and not notarized. Windows or [macOS](docs/apple-silicon.md) may block them. On Linux ARM64, [build from source](#build-and-verify).

To use `brisk` from any folder, add the folder that contains the executable to PATH yourself.

[Anomaly](https://github.com/anomalyco/blood) makes `bcsv`, `btoml`, `bsort`, `bjq`, and `bfzf`. Brisk's YAML and Markdown readers are also written in Blood. [Context.dev](https://github.com/context-dot-dev/blood-browser) makes Blood Browser. The browser has had no security audit. Use it only with trusted pages.

## Try the packaged executable

Run these commands from the unpacked archive. In PowerShell, use `.\brisk.exe` in place of `./brisk`.

```sh
./brisk --version
./brisk tools "last lines of a log"
./brisk csv examples/latency.csv
./brisk grep timeout examples/events.jsonl
./brisk jsonl examples/events.jsonl /message --where /level --eq error --raw
./brisk health
```

The release prints `brisk 0.6.0`. The CSV has three rows and two columns. The search finds line 2 and the JSONL query prints `queue timeout`. The last command reports CPU count and disk space. Linux and Windows also report host memory.

Try the data tools included in 0.6.0.

```sh
./brisk csv examples/latency.csv filter --column ms --op '>' --value 15
./brisk fuzzy srvcyml examples
./brisk yaml examples/service.yaml /server/port
./brisk markdown examples/guide.md section --heading "Start the worker"
```

The filter keeps `compile,32`. Fuzzy search finds `examples/service.yaml`, and the YAML query returns `8080`. The Markdown section includes the readiness check.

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
| MCP client | `brisk mcp` | Two workspace tools and one tool for each installed Blood data program |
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
| Ranked filename matches, YAML queries, Markdown outlines and sections | `fuzzy`, `yaml`, `markdown` | [Blood utilities](docs/blood.md) on demand |
| Filter or slice CSV and TSV, read TOML, sort lines, transform JSON arrays | `csv`, `toml`, `sort`, `array` | [Blood utilities](docs/blood.md) on demand |
| Rendered text, HTML, Markdown, links, metadata, and PNG screenshots | `browse` | [Blood Browser](docs/browser.md) on demand |
| Markdown and links from one public page without JavaScript | `--firecrawl FILE scrape URL` | [Firecrawl Blood](docs/scrape.md), installed separately |
| Knowledge-graph notes (`@modelcontextprotocol/server-memory`) | `setup` (`memory`) | [Brisk Memory](docs/memory.md) in Blood on demand (no Node needed) |
| Structured step-by-step thinking (`@modelcontextprotocol/server-sequential-thinking`) | `setup` (`sequential-thinking`) | [Brisk Thinking](docs/thinking.md) in Blood on demand (no Node needed) |
| Timezone lookups and conversions (`mcp-server-time`) | `setup` (`time`) | [Brisk Time](docs/time.md) in Blood on demand (no Python needed) |
| [T3 Tool Gateway](https://github.com/wells1225/t3-tool-gateway), [Repo Warden](https://github.com/wells1225/warden), and other stdio MCP workflows | `setup`, `index`, `--catalog` | The approved backend and its runtime on demand |

If you know the old command, search for it with `brisk tools`. For example, `brisk tools rg` finds `grep`. Then use `brisk help grep` for Brisk's own arguments. See [the command reference](docs/commands.md) for limits and differences from shell tools.

For manual configuration, see [Connect existing MCP tools](docs/backends.md) and the [sample server manifest](examples/servers.json). Gateway and Repo Warden also support a [prepared launch profile](docs/prepare.md). Brisk opens no network listener. The bundled [Blood data tools](docs/blood.md) and [Blood Browser](docs/browser.md) run on demand.

## Build and verify

From the source tree, run `cargo build --locked --release -j 2`. The native executable is in `target/release`. See [build and verification](docs/build.md) for the test commands and Linux targets. [Performance results](docs/performance.md) distinguish fresh launches, repeated requests, and idle memory.

## License and credits

Brisk is available under the [MIT license](LICENSE). See [third-party notices](THIRD-PARTY.txt) for its Rust dependencies.

The bundled programs retain their upstream licenses and notices in `blood/upstream`. Keep that directory with the programs.
