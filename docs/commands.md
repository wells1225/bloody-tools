# Command reference

Run `bloody-tools help NAME` for parameters and an example. Add `--json` for the machine-readable schema and types. Both `--root DIR` and `--root=DIR` work. The same applies to `--catalog`, `--blood`, `--browser`, and `--firecrawl`. Put `--` before positional text that looks like an option.

Use [`bloody-tools setup`](setup.md) to print connection commands without editing client settings. Use [`bloody-tools switch`](switch.md) to move existing Claude Code or Codex servers after confirmation. Both commands run only on the CLI.

`bloody-tools tools QUERY` shows up to five of the closest matches across Bloody Tools and connected servers. If no tool fits, you may still see results. Check each tool's description before calling it. Try `bloody-tools tools "last lines of a log"`. Search uses tool names, descriptions, parameter names, and common tasks. Exact names, IDs, and familiar commands take priority. Use the Bloody Tools command with its own syntax.

With `--json`, a search returns an object with `note` and `tools`. Run `bloody-tools tools` to list the whole catalog. In MCP, `bloody_tools_help` with `{"query":"last lines of a log"}` searches only enabled tools. Pass `{}` to list them. A search never starts a connected server.

| Search term | Bloody Tools command | Common use |
| --- | --- | --- |
| `rg`, `ripgrep`, `bgrep`, `Select-String` | `grep` | Find matching lines. Use `--regex` for regular expressions. |
| `fd`, `tree`, `Get-ChildItem` | `find`, `ls` | List workspace files and directories. |
| `fzf`, `bfzf` | `fuzzy` | Rank paths when you remember only part of the filename. |
| `yq`, `yml` | `yaml` | Select a value from YAML by path or document index. |
| `md`, `markdown` | `markdown` | List headings or read one section of a local Markdown file. |
| `cat`, `head`, `tail`, `Get-Content` | `read` | Read a line range or the end of a file. |
| `jq`, `bjq` | `json`, `jsonl`, `array` | Select fields with JSON Pointers or transform arrays with the bundled Blood program. |
| `bcsv`, `tsv`, `btoml`, `bsort` | `csv`, `toml`, `sort` | Read tables and configuration or sort lines. |
| `wc`, `sha256sum` | `count`, `hash` | Count text or calculate a digest. |
| `df`, `free` | `health` | Inspect disk space and CPU count. Linux and Windows also report memory. |
| `headless`, `browser`, `blood-browser`, `screenshot` | `browse` | Render a trusted page with Blood Browser. |
| `fcb`, `firecrawl` | `scrape` | Extract Markdown, links, and metadata from a public page. |
| `ps`, `htop`, `Get-Process` | `top` | Rank processes by resident memory on Linux and Windows. |

## Workspace reads

| Command | Result |
| --- | --- |
| `ls [path]` | Sorted names. Directories end in `/`. The default depth is one. |
| `find [glob] [path]` | Matching files. `--count` counts all matches. |
| `du [path]` | Total logical bytes, file count, and largest visible files. `--limit` defaults to 10 and accepts up to 100. |
| `grep PATTERN [path]` | One result per matching line. Line and first byte column both start at one. |
| `read PATH` | UTF-8 text with byte offset. Use `--start` and inclusive `--end` for a line range. |
| `stat [path]` | Path, type, file length, modification time in Unix milliseconds, and read-only flag. |
| `count PATH` | Bytes, ASCII-whitespace-delimited words, and lines. The last unterminated line counts. |
| `hash PATH` | Lowercase SHA-256 of the exact file bytes. |
| `diff LEFT RIGHT` | A unified text diff and a change flag. |

`find`, `fuzzy`, `du`, and `grep` descend up to 64 levels by default. Use `--depth` to restrict a walk. A glob without `/` matches the filename. A glob with `/` matches a workspace-relative path. Quote globs to prevent shell expansion.

Walks read nested `.gitignore` and `.ignore` files. By default they skip hidden entries and directories named `target`, `node_modules`, `dist`, `build`, `__pycache__`, and `coverage`. Use `--hidden` and `--no-ignore` independently. A direct path can select hidden or ignored data. Git metadata stays excluded.

Each ignore file may begin with a UTF-8 byte order mark. A mark on a later line is part of the pattern.

Bloody Tools rejects absolute input paths, parent traversal, links, reparse points, and special files for content reads. The root itself resolves once at startup. This protects against common mistakes. Use an OS account or container to isolate an untrusted workspace. File names can change between checks and opens. Hard-linked files, mounted subtrees, and hidden files can expose data.

## Search and logs

```sh
bloody-tools grep "disk full" logs -i --context 2 --limit 5
bloody-tools grep "^(WARN|ERROR)" logs -r --glob "*.log" --count
bloody-tools read logs/api.log --tail 50
bloody-tools read src/main.rs --start 10 --end 40 -n
bloody-tools du --no-ignore --limit 5
```

- `grep` is literal by default. `-r` enables Rust regex syntax. `-i` ignores case. `--context` allows up to eight lines on either side. `--max-file-bytes` skips larger files. `--count` counts matching lines across all files.
- Text searches preserve the original bytes. A UTF-8 byte order mark occupies the first three byte positions, so a regex anchored at the start of the first line must account for it.
- Matching line excerpts use up to 2,048 bytes. A shortened hit has `clipped:true`. Context excerpts use up to 256 bytes per line. A hit has `context_clipped:true` if any returned neighbor was shortened. These flags are independent of page-level `truncated`. To recover the full text use `read` with the relevant line range.
- A NUL in the initial buffer skips the file. Later binary, malformed UTF-8, and oversized rows increment `skipped`. A nested directory with unreadable ignore rules is skipped as a unit.
- `read --tail N` reads a bounded suffix for the last 1 to 10,000 lines. `read --offset B` resumes at a zero-based UTF-8 byte boundary. Tail, offset, and line selection are separate modes. `-n` prints line numbers in CLI line mode.
- For regular files, JSON `data.eof` reports whether the returned text reaches the end. `data.complete` also requires a starting byte offset of zero. A requested range can fit the byte budget (`truncated:false`) and still end before EOF. Use `data.next_offset` when present for a forward read. A clipped tail omits earlier bytes and has no forward continuation. Standard input omits the two file coverage flags.
- The direct CLI accepts `-` for stdin with `grep`, `count`, `hash`, `read` without seeking, `json`, or `jsonl`. A session always treats `-` as a filename.

## Structured data

```sh
bloody-tools json package.json /scripts --keys
bloody-tools json package.json .scripts.test --raw
bloody-tools jsonl examples/events.jsonl /message --where /level --eq error
bloody-tools jsonl examples/events.jsonl --where /service --eq worker --count
```

`json` selects a value, `--keys` lists object keys or array indexes, and `--length` counts members or Unicode characters. A missing path fails. Use `--pretty` for indented CLI output or `--raw` for unquoted strings.

Bloody Tools validates the entire JSON document even when selecting one field. It skips building subtrees outside that selection. With duplicate keys the last value wins. Counts and key lists treat repeated names as one member.

`json` and `jsonl` accept one UTF-8 byte order mark at the start of the file or stdin. The mark counts toward the byte limit. A mark before a later JSON Lines record is invalid.

A JSON Pointer such as `/users/0/name` supports `~1` for a slash and `~0` for a tilde. Simple dotted paths also work. Omit the selector to return the whole record. `jsonl` skips blank rows. A malformed row stops the operation and reports the record number. `--where` tests field presence. Add `--eq` for a string or `--equals-json` for a typed JSON value. A missing filter field excludes a record. A missing selected field on a matching record fails.

## Blood data commands

The packaged commands use the bundled utilities. Override them with `--blood DIR` and an absolute path. See the [complete command reference and examples](blood.md#command-reference).

```sh
bloody-tools fuzzy srvcyml examples --glob '*.yaml'
bloody-tools yaml examples/service.yaml /server/routes/0 --raw
bloody-tools markdown examples/guide.md outline
bloody-tools markdown examples/guide.md section --index 1
bloody-tools csv examples/latency.csv filter --column ms --op '>' --value 15
bloody-tools csv examples/latency.csv slice --start 1 --len 1
```

## Changes

Both commands preview by default. Previewing an update returns `before` and `after` digests. To apply the same operation to an existing file, supply the exact `before` value as `--expect`. A changed file fails the check. A create uses a no-clobber operation.

Bloody Tools checks the digest of a readable text file before matching the old text. A different digest or a missing file in an existing directory returns `conflict`. Preview again before applying. A file that has become too large, binary, invalid UTF-8 or inaccessible can fail its input checks first. If the path changes during a lookup, you may also see a filesystem error such as `not_found`. For a file that still matches the digest, `not_found` can indicate a missing passage and `ambiguous` indicates multiple matches.

```sh
bloody-tools edit notes.txt "old phrase" "new phrase"
bloody-tools edit notes.txt "old phrase" "new phrase" --apply --expect DIGEST_FROM_PREVIEW
bloody-tools write draft.txt --stdin < prepared.txt
bloody-tools write draft.txt --stdin --apply < prepared.txt
```

The last command assumes `draft.txt` does not exist. `edit` requires one unambiguous, nonempty match. `--all` replaces all non-overlapping matches. `write` takes a complete string or CLI `--stdin`. The parent directory must exist. A clipped preview still describes the complete proposed change. Inspect it before applying.

Bloody Tools stages a replacement in the same directory, locks the current file, syncs the staged file, and rechecks the contents and file identity before replacement. Concurrent programs that ignore locks can still race the last check. The operation covers one file. It does not provide a multi-file transaction or guarantee persistence across power loss.

On Linux, new files follow the process umask. Updates retain ordinary mode bits and refuse unsupported ownership, hard links, special bits, extended attributes, or ACLs. Windows checks ownership and link count, stages updates with owner-only access and uses `ReplaceFileW` to retain the original access rules. Both platforms reject read-only targets.

On Linux, SELinux labels count as extended attributes. Bloody Tools refuses a replacement if either the original or the staged file carries a label. Use a metadata-aware editor on those files. On Windows, an incompatible open handle or byte-range lock returns `conflict`. Wait for the other writer to finish and preview again.

On Windows, a successful update normally removes its temporary backup. If Windows fails partway through a rename, `recovery_required` names the proposed file and backup in the same directory. Inspect these files and the target before doing anything else. Compare their hashes with the preview. The original may still be at the target and the backup may be empty. An error of `backup_retained` means the update **was applied**, but the named backup could not be removed. Do not repeat the edit.

## Git and host diagnostics

```sh
bloody-tools git status
bloody-tools git diff src --staged --stat
bloody-tools git log --limit 5
bloody-tools health
```

On Linux and Windows, you can also rank processes.

```sh
bloody-tools top --limit 5
bloody-tools top worker --limit 3
```

- `git` requires a trusted Git executable on PATH. Set the workspace root to the top of the checkout. Status, history, and diffs use literal path arguments. Bloody Tools disables optional locks, external diffs, text conversion, and interactive prompts. Git can still run repository-configured filters. Only use Git on a trusted checkout.
- For status and unstaged diffs, Bloody Tools asks Git for `core.autocrlf` and `core.eol` in configuration order. This keeps CRLF checkouts comparable to the index. The lookup and the command share the 10-second limit. The lookup accepts up to 8 KiB of matching settings.
- Other system and user settings stay out of the Git command. Global exclusions can change what appears in status, and a checkout owned by another account may fail even if your normal Git configuration includes a `safe.directory` exception. Use the checkout owner's account.
- Files managed by Git LFS or another filter configured only in user or system settings may differ from ordinary Git output. Use the repository's normal Git environment to inspect those files. Bloody Tools reports an error for unrecognized line-ending values. Its working-tree commands run a configuration lookup followed by the main Git operation.
- `health` reports available CPUs and disk space at the workspace. On Linux and Windows, it also reports host memory. Linux adds available swap, cumulative swap page counters, load, OOM kills, and memory pressure when exposed. A single counter snapshot is not a rate.
- On cgroup v2 systems mounted at `/sys/fs/cgroup`, `cgroup_current_bytes` tracks this process's group. `cgroup_limit_bytes` appears for a finite local limit. `cgroup_margin_bytes` is the smallest nonnegative difference between a visible limit and current usage along the hierarchy. This margin includes the effect of other processes in the group. It does not estimate reclaimable memory.
- On Linux and Windows, `top` ranks processes by resident bytes. It returns only process name, PID, and resident size. An optional name substring ignores case. Protected or vanished processes can be skipped. Use `--limit` for 1 to 100 results, default 10.

## Headless browser

Use `bloody-tools browse URL` or supply literal HTML with `--html` or `--stdin`. For agent sessions, opt in with `--allow-browser` or select an absolute path with `--browser FILE`. See [Blood Browser setup and page options](browser.md) for the trust boundary, supported output formats, and MCP examples.

## Public page scraping

Use `bloody-tools --firecrawl FILE scrape URL` with the absolute path to a separate Firecrawl Blood executable. Add `--json` for links, metadata, and warnings. See [Scrape a public page](scrape.md) for the network restrictions and agent setup.

## Verified tool plans

Use `bloody-tools --allow-plans plan [--check] [--stdin | FILE]`. Input defaults to stdin. A file path is relative to the workspace. Put `--check` before or after the input to return a manifest without running steps.

Plans are off by default. The CLI uses the same startup permissions as an agent session, including `--allow-write` for previews. See [Verified tool plans](plans.md) for the JSON schema, optional `--plan-blood-check FILE`, and session examples.

## Limits and exit codes

| Resource | Limit |
| --- | --- |
| Structured request and session response | 1 MiB per frame, including the input line terminator |
| Text or result budget where `--bytes` is available | 32 KiB default, 128 KiB maximum, excluding outer JSON and formatting |
| Paged lists | 50 rows by default, 1,000 maximum. Use `--skip` to resume. |
| Walk | 100,000 visited entries or 8 MiB of names. Each ignore file is limited to 64 KiB. |
| Grep pattern and glob | 8,192 and 1,024 bytes, respectively |
| Grep or JSONL record | 256 KiB including the line terminator |
| Plan input and output | 128 KiB input. Output defaults to 32 KiB, up to 128 KiB. |
| Plan steps and calls | 64 steps across 4 levels. Up to 16 parallel children and 2 read workers. Worst-case calls default to 32, up to 64. |
| Plan loops and expressions | 64 iterations per loop, 128 total. 4,096 evaluations, 1,024 array elements per expression result, 2 MiB of bindings. |
| Plan execution | 15,000 ms by default, 100 to 30,000 ms. Optional Blood check has a separate 5-second deadline. |
| Native JSON input | 1 MiB |
| Blood data commands | 1 MiB for CSV, line sorting, Markdown or a fuzzy path list. 256 KiB for YAML, TOML and JSON arrays. Each program has a five-second deadline. |
| JSON kept in memory for one selection or one request | 131,072 units. Each object costs 16, each array 4, each field name 2, and each scalar 1. |
| Diff and change inputs | 2 MiB and up to 50,000 newlines per file. Session framing can impose a smaller limit. |
| Git | 10 seconds, with a bounded text response |
| Browser | 5 seconds by default, 15 seconds maximum, plus a 1-second process allowance. The engine's JSON response must fit within 1 MiB minus 4 KiB. |

The JSON limit accounts for the cost of many small objects. A dense array can fit under the byte cap and still exceed this limit. Use `--length` or a narrower pointer to avoid retaining the full array. Split very large documents into JSON Lines when possible.

Direct CLI exit codes are `0` for success, `1` for an empty text-mode `grep`, `find`, or `fuzzy` page, `2` for a general failure, `3` for a conflict, missing update precondition, ambiguous edit or ambiguous Markdown heading, and `4` for `denied` or `capability_denied`. Empty JSON pages succeed. `call` returns `2` for a failed tool response, except that an enabled plan returns `4` for either denial code. For `rpc` and `mcp`, check each response. A clean EOF returns `0` even after a handled request error.
