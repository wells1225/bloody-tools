# Read data with Blood utilities

Bloody Tools runs seven native Blood utilities on demand. Each command starts at most one program and closes it after the reply. Older bundles can contain a subset. Use `bloody_tools_help` in a compact MCP session to see the tools your client can call.

## Enable the commands

Keep the `blood` directory beside the real Bloody Tools executable. Bloody Tools checks only that location. It ignores links in the bundle and never searches the project or PATH. An explicit `--blood DIR` replaces the bundle for data commands only. Use an absolute path to a trusted directory.

Keep Bloody Tools and the utilities outside any workspace where you grant write access. Bloody Tools skips a bundle inside a writable workspace so other commands still work. Explicit unsafe paths fail at startup. Keep `blood/upstream` and `blood/sources.json` with the programs.

On Linux, the data tools require glibc 2.34 or later. The x86-64 archive uses the upstream baseline build. Bloody Tools itself is a static musl executable on Linux. The Windows x64 package uses the upstream Windows releases. The Mac package uses the upstream Apple Silicon releases, which declare macOS 15 as their minimum.

Run the following commands from the unpacked folder. The direct commands can use the adjacent utilities. For RPC, copy the examples to a temporary project and pass its path as `--root`. Even a read-only session skips bundled programs inside its workspace.

```sh
./bloody-tools csv examples/latency.csv stats --column ms
./bloody-tools csv examples/latency.csv filter --column ms --op '>' --value 15
./bloody-tools csv examples/latency.csv slice --start 1 --len 1
./bloody-tools fuzzy srvcyml examples --glob '*.yaml'
./bloody-tools yaml examples/service.yaml /server/port
./bloody-tools markdown examples/guide.md outline
./bloody-tools markdown examples/guide.md section --heading "Start the worker"
./bloody-tools toml examples/service.toml server.port
./bloody-tools array examples/jobs.json group --field state
./bloody-tools sort examples/events.jsonl --unique
project=$(mktemp -d) &&
  cp -R examples "$project/" &&
  ./bloody-tools --root "$project" rpc < examples/blood.jsonl
```

On Windows, use PowerShell.

```powershell
.\bloody-tools.exe csv examples/latency.csv stats --column ms
$project = New-Item -ItemType Directory -Path "$env:TEMP\bloody-tools-$([guid]::NewGuid())"
Copy-Item -LiteralPath .\examples -Destination $project.FullName -Recurse
Get-Content -Encoding UTF8 examples/blood.jsonl | .\bloody-tools.exe --root $project.FullName rpc
```

Check each reply for `"ok":true`. From the unpacked folder, `./bloody-tools rpc < examples/blood.jsonl` and `Get-Content -Encoding UTF8 examples/blood.jsonl | .\bloody-tools.exe rpc` use the installation as the workspace. Those requests return `denied` even when the process exits successfully.

The three latency values have a mean of 17. The filter keeps `compile,32` and the slice returns `test,12`. Fuzzy search finds `examples/service.yaml`. The YAML and TOML queries both return `8080`. The Markdown section includes the nested readiness check.

## Command reference

| Bloody Tools command | Blood program | Options and result |
| --- | --- | --- |
| `csv PATH [ACTION]` | [bcsv 0.1.3](https://anoma.ly/release/bcsv/cli/stable.json) | Count rows and columns, read JSON rows, compute statistics, select columns, filter rows or read a range. Add `--tsv` for tab-separated input. |
| `fuzzy QUERY [PATH]` | [bfzf 0.1.0](https://github.com/anomalyco/blood/tree/f3fc22cb0beab5bef698feaf274a7d472deb61af/apps/bfzf) | Rank matching file paths. The search starts at the workspace root by default. |
| `yaml PATH [POINTER]` | `bloody-tools-yaml` | Read a YAML document or select a value using the same paths and output options as `json`. |
| `markdown PATH [ACTION]` | `bloody-tools-markdown` | List headings with line ranges, or retrieve a section by title or index. |
| `toml PATH [GET]` | [btoml 0.2.0](https://anoma.ly/release/btoml/cli/stable.json) | Returns a JSON value. Omit `GET` for the whole document or supply a path such as `servers[0].port`. Add `--tagged` for type tags. |
| `sort PATH` | [bsort 0.1.1](https://anoma.ly/release/bsort/cli/stable.json) | Sort lines in the C locale. `--order` accepts `text`, `number`, `size` or `version`. Add `--field 2` for a whitespace-delimited key, `--unique` to keep one line per key, or `--reverse`. |
| `array PATH [ACTION]` | [bjq 0.1.2](https://anoma.ly/release/bjq/cli/stable.json) | `sort` and `unique` compare values or a named field. `group` and `pluck` require `--field NAME`. Bloody Tools passes the name as literal data to a fixed filter. |

`array` expects one JSON array. For a JSON Pointer or a stream of JSON records, use the built-in [json and jsonl commands](commands.md#structured-data). The interface excludes user-supplied jq programs, external modules, arbitrary process flags, and output paths.

### CSV and TSV

The first row supplies column names. `count` is the default and excludes the header from the row count. `rows` returns JSON objects with string values. `stats --column NAME` reports numeric statistics for finite values, including population standard deviation.

Use a column name or a 1-based column number. These actions return delimited text with the header, including when no data rows match.

| Action | Result |
| --- | --- |
| `select --column id,ms` | Keep the named columns in the given order. |
| `filter --column ms --op '>' --value 15` | Return every row whose `ms` value exceeds 15. Quote the operator so the shell treats it as an argument. |
| `slice --start 1 --len 5` | Skip the first data row and return up to five rows. The start defaults to zero and the length defaults to the rest of the file. A zero length returns only the header. |

The operators `==`, `!=` and `contains` compare text. For `>`, `<`, `>=` and `<=`, a numeric comparison value selects numeric ordering and skips nonnumeric fields. Other comparison values use text ordering. The comparison value is a literal string of up to 512 bytes without control characters. Use `--value=` to match an empty field.

### Fuzzy file search

Use `bloody-tools fuzzy "setup bndld" src` when you remember parts of a path. Bloody Tools walks files with the same [workspace and ignore rules as find](commands.md#workspace-reads). Only relative filenames go to `bfzf`. Bloody Tools checks every returned path against that list.

Use `--glob`, `--depth`, `--hidden` and `--no-ignore` to control the candidates. If the path list exceeds 1 MiB, narrow the search with a directory or glob. Bloody Tools ranks the full candidate list before applying `--skip`, `--limit` and `--bytes`. A truncated response includes the next offset.

The default `--case smart` makes an uppercase search term case-sensitive. Choose `--case sensitive` or `--case insensitive` to override it. `--exact` uses substring matching for ordinary terms. See the [Blood query rules](https://github.com/anomalyco/blood/tree/f3fc22cb0beab5bef698feaf274a7d472deb61af/pkg/fuzzy) for special terms.

### YAML

Use `/server/routes/0` or `.server.routes.0` for the first route. Omit the pointer to read the whole document. `--keys`, `--length`, `--pretty` and `--raw` work as for [JSON](commands.md#structured-data). For a file with several documents, select one with `--doc N`, starting at zero. A missing document or path returns `not_found`, as does a file containing only comments or whitespace.

The Blood YAML 1.2 parser resolves scalar types and aliases. Quoted identifiers such as `"001"` stay strings. Plain integers outside the signed and unsigned 64-bit ranges stay strings to preserve their digits. A `<<` key stays literal. Bloody Tools rejects duplicate keys, keys that collide as JSON strings, complex mapping keys and non-finite floats.

The reader limits nesting to 64 levels, the parse tree to 32,768 nodes and alias expansion to 256 references. Both decoded data and the intermediate JSON document must fit within 1 MiB. Bloody Tools applies the requested result budget after selecting the value.

### Markdown

`outline` is the default. Each heading gives its zero-based `index`, `level`, `title` and 1-based inclusive `line` and `end_line`. Use `--max-level 2` to keep only the first two levels. Indexes still refer to the full outline.

`section --heading "Start the worker"` includes the heading, its body and its subsections up to the next heading of equal or higher rank. Text mode preserves the original line endings. JSON responses include the same heading fields and the original Markdown in `text`.

Titles keep inline Markdown. The outline replaces each tab or line break in a title with a space. Use the displayed title with `--heading`. Matching ignores surrounding whitespace and ASCII letter case. A missing selection returns `not_found`. When several titles match, Bloody Tools returns `ambiguous`. Use `section --index N` to select one of them.

The reader recognizes ATX and Setext headings outside lists, block quotes and code blocks. It skips front matter delimited by an opening `---` on the first line and a closing `---` or `...`. It does not interpret the front matter as YAML.

## Agent calls

The standard [MCP launch arguments](agents.md#connect-an-mcp-client) enable the bundled tools. Both MCP modes advertise `bloody_tools_csv`, `bloody_tools_toml`, `bloody_tools_sort`, `bloody_tools_array`, `bloody_tools_fuzzy`, `bloody_tools_yaml` and `bloody_tools_markdown` individually. Only installed programs in the chosen directory appear. Use each tool's own name. For example, call `bloody_tools_csv` with these arguments.

```json
{"path":"examples/latency.csv","action":"filter","column":"ms","op":">","value":"15"}
```

The `call` and `rpc` interfaces use the short names in [blood.jsonl](../examples/blood.jsonl). Use workspace-relative paths. The direct CLI accepts `-` for standard input on file readers. Fuzzy search always walks the workspace.

## Limits and trust

- Use UTF-8 without NUL bytes. Bloody Tools removes one leading UTF-8 byte order mark after checking the file size. CSV, Markdown and line sorting accept 1 MiB. JSON arrays, TOML and YAML accept 256 KiB. The [JSON complexity limit](commands.md#limits-and-exit-codes) also applies.
- JSON numbers use the same representation as the built-in commands. Quote identifiers outside the signed and unsigned 64-bit integer ranges to avoid rounding.
- The default result budget is 32 KiB. Set `--bytes` up to 131072. Fuzzy search pages its results. Other commands return `limit` and discard partial output when a result is too large.
- Each utility gets five seconds. A failed utility returns `blood` unless it reports a specific selection or limit error. Fuzzy search returns an empty page when nothing matches. Bloody Tools omits tool diagnostics that might contain file data.
- Bloody Tools checks the file against the workspace and pipes its data to the utility in a private temporary directory. With `max_live` set to 1, Bloody Tools closes the current specialist first. Higher limits leave specialists open. The program receives no input path. Its environment contains temporary paths and, on Windows, system directory variables.
- Treat the program directory as executable code. Protect it and its parent directories. Bloody Tools rejects a program directory inside the workspace in `call`, `rpc`, and `mcp` sessions unless `--trust-workspace-programs` is set, and also rejects it when `--allow-write` is used. `--trust-workspace-programs` cannot be combined with `--allow-write`. It does not authenticate the binary or sandbox CPU, memory or network access. Apply service limits on shared servers.

The original four tools come from [Anomaly's Blood applications](https://github.com/anomalyco/blood/tree/427981f4d5a53da52eaa1f70b75170bd23c2de46/apps). The [local build](build.md#build-the-blood-programs) adds Anomaly's `bfzf` and Bloody Tools' YAML and Markdown readers. Bloody Tools invokes the programs directly. It never installs shims or falls back to a shell command.
