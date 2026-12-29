# Brisk

One Rust executable for searching code, reading logs, editing files, querying JSON, and checking server memory. Run a command and exit, or reuse one process over stdio. Brisk opens no network listener. Its optional MCP adapters start on the first specialist call and stop when idle.

Already use MCP servers? Start with [`brisk setup`](docs/setup.md) to choose which tools Brisk can run. Setup requires Brisk 0.4.0. [Build from source](#build-and-verify) while the packaged version is 0.3.0.

Brisk 0.3 adds a [faster launch profile for Gateway and Warden](docs/prepare.md) and four [Blood data commands](docs/blood.md). Run CSV statistics, read TOML, sort lines, or group JSON arrays. The optional [Blood Browser](docs/browser.md) still runs one page at a time. The core needs no Blood installation.

## Try the packaged executable

[Download Brisk 0.3.0](https://github.com/wells1225/brisk/releases/tag/v0.3.0) for Mac (Apple Silicon), Windows x64, or Linux x86-64. For Linux ARM64, [build from source](#build-and-verify).

Verify the archive's SHA-256 against `SHA256SUMS`, then unpack it in an empty folder. Run these commands from that folder. On Windows, use `.\brisk.exe` in place of `./brisk`.

The programs are not notarized by Apple or signed for Windows, so either system may block them or show a warning. On a Mac, read [Run Brisk on Apple Silicon](docs/apple-silicon.md) first.

```sh
./brisk --version
./brisk grep timeout examples/events.jsonl
./brisk jsonl examples/events.jsonl /message --where /level --eq error --raw
./brisk health
```

The search finds line 2. The JSONL query prints `queue timeout`. The last command reports memory and disk space for this host. On a Mac it reports CPU count and disk space.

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
| Existing specialist tools | `brisk mcp --catalog /etc/brisk/catalog.json` | One session and at most one active backend at a time |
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
| Memory, disk, and process snapshots | `health`, `top` | Brisk alone |
| Repository status, diffs, and history | `git` | Git on PATH |
| CSV, TSV, TOML, line sorting, and JSON arrays | `csv`, `toml`, `sort`, `array` | [Blood utilities](docs/blood.md) on demand |
| Rendered text, HTML, Markdown, links, metadata, and PNG screenshots | `browse` | [Blood Browser](docs/browser.md) on demand |
| [T3 Tool Gateway](https://github.com/wells1225/t3-tool-gateway), [Repo Warden](https://github.com/wells1225/warden), and other stdio MCP workflows | `index`, `--catalog` | The approved backend and its runtime on demand |

If you know the old command, search for it with `brisk tools`. For example, `brisk tools rg` finds `grep`. Then use `brisk help grep` for Brisk's own arguments. See [the command reference](docs/commands.md) for limits and differences from shell tools.

[Connect existing MCP tools](docs/backends.md) to preserve their own policies. The [sample server manifest](examples/servers.json) has starter entries for Gateway and Repo Warden. Brisk has no general shell runner. It does not install, unregister, or change other tools.

## Build and verify

From the source tree, run `cargo build --locked --release -j 2`. The native executable is in `target/release`. See [build and verification](docs/build.md) for the test commands and Linux targets. [Performance results](docs/performance.md) distinguish fresh launches, repeated requests, and idle memory.

## License and credits

Brisk is available under the [MIT license](LICENSE). It is written in Rust.

The optional Blood programs are separate projects under their own licenses. `bcsv`, `btoml`, `bsort` and `bjq` come from [Anomaly](https://github.com/anomalyco/blood). [Blood Browser](https://github.com/context-dot-dev/blood-browser) comes from Context.dev.
