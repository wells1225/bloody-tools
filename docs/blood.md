# Read data with Blood utilities

Brisk includes four native Blood utilities. Each command starts one program and closes it after the reply.

## Enable the commands

Keep the `blood` directory beside the real Brisk executable. Brisk checks only that location. It ignores links in the bundle and never searches the project or PATH. An explicit `--blood DIR` replaces the bundle for data commands only. Use an absolute path to a trusted directory.

Keep Brisk and the utilities outside any workspace where you grant write access. Brisk skips a bundle inside a writable workspace so other commands still work. Explicit unsafe paths fail at startup. Keep `blood/upstream` and `blood/sources.json` with the programs.

On Linux, the data tools require glibc 2.34 or later. The x86-64 archive uses the upstream baseline build. Brisk itself is a static musl executable on Linux. The Windows x64 package uses the upstream Windows releases. The Mac package uses the upstream Apple Silicon releases, which declare macOS 15 as their minimum.

```sh
./brisk csv examples/latency.csv stats --column ms
./brisk toml examples/service.toml server.port
./brisk array examples/jobs.json group --field state
./brisk sort examples/events.jsonl --unique
./brisk rpc < examples/blood.jsonl
```

On Windows, use PowerShell.

```powershell
.\brisk.exe csv examples/latency.csv stats --column ms
Get-Content -Encoding UTF8 examples/blood.jsonl | .\brisk.exe rpc
```

The three latency values have a mean of 17. The TOML query returns `8080`. The array operation groups the three jobs by state.

## Command reference

| Brisk command | Blood program | Options and result |
| --- | --- | --- |
| `csv PATH [ACTION]` | [bcsv 0.1.3](https://anoma.ly/release/bcsv/cli/stable.json) | `count` returns rows and columns. `rows` returns JSON objects with string values. `stats --column NAME` returns numeric statistics. `select --column id,ms` returns delimited text. Add `--tsv` for tab-separated input. |
| `toml PATH [GET]` | [btoml 0.2.0](https://anoma.ly/release/btoml/cli/stable.json) | Returns a JSON value. Omit `GET` for the whole document or supply a path such as `servers[0].port`. Add `--tagged` for type tags. |
| `sort PATH` | [bsort 0.1.1](https://anoma.ly/release/bsort/cli/stable.json) | Sort lines in the C locale. `--order` accepts `text`, `number`, `size` or `version`. Add `--field 2` for a whitespace-delimited key, `--unique` to keep one line per key, or `--reverse`. |
| `array PATH [ACTION]` | [bjq 0.1.2](https://anoma.ly/release/bjq/cli/stable.json) | `sort` and `unique` compare values or a named field. `group` and `pluck` require `--field NAME`. Brisk passes the name as literal data to a fixed filter. |

The first CSV row supplies headers. The count excludes that row. Column numbers start at 1. The statistics cover finite numbers and report population standard deviation. Use `rows` for quoted fields with embedded commas or newlines.

`array` expects one JSON array. For a JSON Pointer or a stream of JSON records, use the built-in [json and jsonl commands](commands.md#structured-data). The interface excludes user-supplied jq programs, external modules, arbitrary process flags, and output paths.

## Agent calls

The standard [MCP launch arguments](agents.md#connect-an-mcp-client) enable the bundled data tools. Brisk advertises `brisk_csv`, `brisk_toml`, `brisk_sort` and `brisk_array` individually in both MCP modes. Only installed programs in the chosen directory appear. Each tool requires its own MCP name. For example, call `brisk_csv` with these arguments.

```json
{"path":"examples/latency.csv","action":"stats","column":"ms"}
```

The `call` and `rpc` interfaces use the short names in [blood.jsonl](../examples/blood.jsonl). Use a workspace-relative file. In a direct CLI invocation only, `-` can read standard input.

## Limits and trust

- Use UTF-8 without NUL bytes. Brisk removes one leading UTF-8 byte order mark after checking the file size. CSV and line sorting accept 1 MiB. JSON arrays and TOML accept 256 KiB. The [JSON complexity limit](commands.md#limits-and-exit-codes) also applies.
- JSON numbers use the same representation as the built-in commands. Quote identifiers outside the signed and unsigned 64-bit integer ranges to avoid rounding.
- The default result budget is 32 KiB. Set `--bytes` up to 131072. An oversized result returns `limit`. Brisk discards partial output.
- Each utility gets five seconds. A nonzero exit returns `blood` with the exit status. Brisk omits tool diagnostics that might contain file data. Check the column, selector, format or program version.
- Brisk checks the file against the workspace and pipes its data to the utility in a private temporary directory. With `max_live` set to 1, Brisk closes the current specialist first. Higher limits leave specialists open. The program receives no input path. Its environment contains temporary paths and, on Windows, system directory variables.
- Treat the program directory as executable code. Protect it and its parent directories. Brisk checks paths and rejects a writable workspace as a tool location. It does not authenticate the binary or sandbox CPU, memory or network access. Apply service limits on shared servers.

The utilities come from [Anomaly's Blood applications](https://github.com/anomalyco/blood/tree/427981f4d5a53da52eaa1f70b75170bd23c2de46/apps). Brisk invokes the programs directly. It never installs shims or falls back to a shell command.
