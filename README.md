# Bloody Tools

**Blood inside. Rust outside.**

Brisk is now Bloody Tools. Run the [installer](#in-a-terminal) to upgrade an existing installation. See the [upgrade notes](CHANGELOG.md#080) for backup and recovery instructions.

AI coding agents keep every connected tool server running. Bloody Tools opens a server when your agent needs it and closes it when idle. You also get fast tools for finding files, searching text, and working with data.

[On Windows 11 with two example `npx` servers](docs/performance.md#two-servers-launched-with-npx), median private memory one minute after listing tools was 259.6 MiB for the direct connections and 2.04 MiB for Bloody Tools and its console host.

## Downloads

[Bloody Tools 0.8.0](https://github.com/wells1225/bloody-tools/releases/tag/v0.8.0) is the latest release. Each archive includes Bloody Tools, the Blood data tools, and Blood Browser.

| System | Portable archive | Installer |
| --- | --- | --- |
| Windows x64 | [Download ZIP](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/bloody-tools-0.8.0-windows-x64.zip) | [install.ps1](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/install.ps1) |
| Apple Silicon, macOS 15 or later | [Download tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/bloody-tools-0.8.0-macos-arm64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/install.sh) |
| Linux x86-64 | [Download tar.gz](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/bloody-tools-0.8.0-linux-x86_64.tar.gz) | [install.sh](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/install.sh) |

[SHA256SUMS](https://github.com/wells1225/bloody-tools/releases/download/v0.8.0/SHA256SUMS) · [0.8.0 source ZIP](https://github.com/wells1225/bloody-tools/archive/refs/tags/v0.8.0.zip) · [All downloads and older versions](docs/downloads.md)

GitHub signs a [release attestation](docs/downloads.md#verify-a-download) that covers the archives, installers, and checksums. The Mac programs have Apple Developer ID signatures and notarization. Windows may show an unknown publisher because the programs and PowerShell installer lack Authenticode signatures.

[`bloody-tools scrape`](docs/scrape.md) reads one public page, PDF, or Word document with a separate copy of Firecrawl Blood. It returns Markdown, links, and metadata. Scraping stays off until you supply `--firecrawl` and the executable's absolute path. Bloody Tools disables cloud fallback. [Get Firecrawl for Windows, Mac, or Linux](docs/scrape.md#get-firecrawl-blood).

The download includes [Memory](docs/memory.md), [Thinking](docs/thinking.md), and [Time](docs/time.md). Memory reuses unchanged notes across requests. [Indexed Recall](https://github.com/wells1225/bloody-tools/tree/v0.8.0/tools/recall) is a separate, optional source build.

## Install

### With your agent

Copy this request into your agent's chat.

> Install Bloody Tools from https://github.com/wells1225/bloody-tools/releases/latest. Verify the GitHub release attestation and check the archive for my system against `SHA256SUMS`, unpack it, and run `bloody-tools setup --json`. Keep any existing memory setup unchanged. Otherwise, ask me here once, "Enable Bloody Tools Memory? I can save notes on this computer and use them across sessions and projects." Unless I say yes, finish with Memory off.

The download includes [Memory](docs/memory.md#how-to-turn-it-on). You can enable it later without downloading Bloody Tools again. [Setup for agents](docs/setup.md#use-scripts-or-agents) explains how to select individual tools.

### In a terminal

These commands run the latest installer directly. To verify it before you run it, [download the installer and check the release attestation](docs/downloads.md#verify-a-download) first.

**Windows x64** (PowerShell)

```powershell
irm https://github.com/wells1225/bloody-tools/releases/latest/download/install.ps1 | iex
```

**Apple Silicon Mac or Linux x86-64**

```sh
curl -fsSL https://github.com/wells1225/bloody-tools/releases/latest/download/install.sh | sh
```

The installer checks the archive's SHA-256 and starts [setup](docs/setup.md). Setup leaves your client settings alone.

## Move the tools you already use

In a project you trust, run [`bloody-tools switch`](docs/switch.md) to see which Claude Code and Codex servers can move. After you confirm, Bloody Tools starts and checks the servers, backs up your settings, and moves the compatible entries. Run `bloody-tools switch --undo` to restore the previous settings.

To choose individual tools and apply the settings yourself, run `bloody-tools setup`.

1. Enter the numbers of servers you trust. Bloody Tools starts them to list their tools.
2. Choose which tools your agent may use. Use the range shown for all or press Enter to skip.
3. Confirm your choices. Replace each `REPLACE_ME` with the value from the original entry before pasting your client's commands. To keep values out of shell history, use `--json` and edit the settings file instead.
4. Restart your client and give your agent the printed request to test one tool from each server.
5. Save a private copy of the originals. Remove only the servers whose tool worked.

## Try it with your agent

> Use Bloody Tools to list the files in this project. Which file should I read first?

## Other ways to install

For a manual install, [download the archive](#downloads) and [check its SHA-256](docs/downloads.md#verify-a-download). Unpack the whole archive into an empty folder. Run `.\bloody-tools.exe setup` in PowerShell or `./bloody-tools setup` on Mac or Linux from that folder. On [macOS](docs/apple-silicon.md), keep Gatekeeper and quarantine enabled. On Linux ARM64, [build from source](#build-and-verify).

To use `bloody-tools` from any folder, add the folder that contains the executable to PATH yourself.

[Anomaly](https://github.com/anomalyco/blood) makes `bcsv`, `btoml`, `bsort`, `bjq`, and `bfzf`. Bloody Tools' YAML and Markdown readers are also written in Blood. [Context.dev](https://github.com/context-dot-dev/blood-browser) makes Blood Browser. The browser has had no security audit. Use it only with trusted pages.

## Try the packaged executable

Run these commands from the unpacked archive. In PowerShell, use `.\bloody-tools.exe` in place of `./bloody-tools`.

```sh
./bloody-tools --version
./bloody-tools tools "last lines of a log"
./bloody-tools csv examples/latency.csv
./bloody-tools grep timeout examples/events.jsonl
./bloody-tools jsonl examples/events.jsonl /message --where /level --eq error --raw
./bloody-tools health
```

The release prints `bloody-tools 0.8.0`. The CSV has three rows and two columns. The search finds line 2 and the JSONL query prints `queue timeout`. The last command reports CPU count and disk space. Linux and Windows also report host memory.

Try the data tools included in 0.8.0.

```sh
./bloody-tools csv examples/latency.csv filter --column ms --op '>' --value 15
./bloody-tools fuzzy srvcyml examples
./bloody-tools yaml examples/service.yaml /server/port
./bloody-tools markdown examples/guide.md section --heading "Start the worker"
```

The filter keeps `compile,32`. Fuzzy search finds `examples/service.yaml`, and the YAML query returns `8080`. The Markdown section includes the readiness check.

For an existing project, pass the root once. Paths inside a request are relative to that directory.

```sh
./bloody-tools --root /srv/project find "*.rs" --limit 10
./bloody-tools --root /srv/project --json grep TODO --glob "*.rs"
./bloody-tools help grep
./bloody-tools tools memory
./bloody-tools tools rg
./bloody-tools tools jq
```

## Pick an agent interface

| Use case | Command | What stays running |
| --- | --- | --- |
| One shell operation | `bloody-tools --json read src/main.rs` | Nothing after the reply |
| One JSON request | `bloody-tools call` | Nothing after stdin closes |
| Repeated JSON requests | `bloody-tools rpc` | One process until EOF |
| MCP client | `bloody-tools mcp` | Two workspace tools and one tool for each installed Blood data program |
| Client that requires a separate schema per tool | `bloody-tools mcp --full` | One stdio session with individual names |
| Existing specialist tools | `bloody-tools mcp --catalog /etc/bloody-tools/catalog.json` | One open server by default. [Set `max_live`](docs/backends.md#lifecycle-and-trust-boundaries) to keep up to eight open until idle. |
| Tabular data, configuration, and sorting | `bloody-tools mcp` | One session. Each utility exits after its reply |
| Trusted pages | `bloody-tools mcp --allow-browser` | One session. The renderer exits after each page |
| [Recorded tool calls](docs/time-travel.md) | `bloody-tools replay list STORE` | Nothing after the reply |

Start with [the agent setup guide](docs/agents.md). The [sample request stream](examples/requests.jsonl) works from this folder. A session starts with workspace reads enabled. Add native Git, host metrics, and changes separately. An optional catalog grants additional powers independently of these flags.

## Time-travel tool calls

Recording is off by default. Start a session with `bloody-tools --root project --record history mcp` to save calls in a private folder outside the project. After the session ends, run `bloody-tools replay ui history` to export an offline timeline.

You can inspect a call, rewind file changes, or retry with different arguments on a new branch. External calls never run again. [Set a storage limit and try a replay](docs/time-travel.md).

## What Bloody Tools can replace

| Work | Bloody Tools commands | Runtime needed |
| --- | --- | --- |
| Directory listings, file search, text search, and size rankings | `ls`, `find`, `grep`, `du` | Bloody Tools alone |
| File ranges, log tails, metadata, counts, and digests | `read`, `stat`, `count`, `hash` | Bloody Tools alone |
| JSON paths, log filtering, and record counts | `json`, `jsonl` | Bloody Tools alone |
| File comparisons and exact changes | `diff`, `edit`, `write` | Bloody Tools alone |
| CPU count and disk space | `health` | Bloody Tools alone |
| Host memory and process snapshots | `health`, `top` | Bloody Tools on Linux or Windows |
| Repository status, diffs, and history | `git` | Git on PATH |
| Ranked filename matches, YAML queries, Markdown outlines and sections | `fuzzy`, `yaml`, `markdown` | [Blood utilities](docs/blood.md) on demand |
| Filter or slice CSV and TSV, read TOML, sort lines, transform JSON arrays | `csv`, `toml`, `sort`, `array` | [Blood utilities](docs/blood.md) on demand |
| Rendered text, HTML, Markdown, links, metadata, and PNG screenshots | `browse` | [Blood Browser](docs/browser.md) on demand |
| Markdown and links from one public page without JavaScript | `--firecrawl FILE scrape URL` | [Firecrawl Blood](docs/scrape.md), installed separately |
| Knowledge-graph notes (`@modelcontextprotocol/server-memory`) | `setup` (`memory`) | [Bloody Tools Memory](docs/memory.md) in Blood on demand (no Node needed) |
| Structured step-by-step thinking (`@modelcontextprotocol/server-sequential-thinking`) | `setup` (`sequential-thinking`) | [Bloody Tools Thinking](docs/thinking.md) in Blood on demand (no Node needed) |
| Timezone lookups and conversions (`mcp-server-time`) | `setup` (`time`) | [Bloody Tools Time](docs/time.md) in Blood on demand (no Python needed) |
| [T3 Tool Gateway](https://github.com/wells1225/t3-tool-gateway), [Repo Warden](https://github.com/wells1225/warden), and other stdio MCP workflows | `setup`, `index`, `--catalog` | The approved backend and its runtime on demand |

If you know the old command, search for it with `bloody-tools tools`. For example, `bloody-tools tools rg` finds `grep`. Then use `bloody-tools help grep` for Bloody Tools' own arguments. See [the command reference](docs/commands.md) for limits and differences from shell tools.

For manual configuration, see [Connect existing MCP tools](docs/backends.md) and the [sample server manifest](examples/servers.json). Gateway and Repo Warden also support a [prepared launch profile](docs/prepare.md). Bloody Tools opens no network listener. The bundled [Blood data tools](docs/blood.md) and [Blood Browser](docs/browser.md) run on demand.

## Build and verify

From the source tree, run `cargo build --locked --release -j 2`. The native executable is in `target/release`. See [build and verification](docs/build.md) for the test commands and Linux targets. [Performance results](docs/performance.md) distinguish fresh launches, repeated requests, and idle memory.

## License and credits

Bloody Tools is available under the [MIT license](LICENSE). See [third-party notices](THIRD-PARTY.txt) for its Rust dependencies.

The bundled programs retain their upstream licenses and notices in `blood/upstream`. Keep that directory with the programs.
