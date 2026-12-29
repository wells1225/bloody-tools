# Brisk Git (`brisk-git`)

`brisk-git` is a small, standalone stdio MCP server built for Brisk in Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)). It implements the read-only Git tools from `mcp-server-git` `2026.12.25` (by the Model Context Protocol project) without needing Python or GitPython.

It requires `git` to be installed on `PATH` (Git 2.31 or newer for `GIT_CONFIG_COUNT`).

> **Trust warning:** A repository you do not trust is not safe to open with `brisk-git`. Just like running `git` directly, `git` reads the repository's own configuration (such as `core.fsmonitor`, filters, and drivers), which can start programs.

## What it does (Part 1)

`brisk-git` exposes eight read-only tools in the same order and with the same names, descriptions, JSON Schemas, `outputSchema`, and annotations as `mcp-server-git` `2026.12.25`:

- `git_status`: working tree status (`--ignore-submodules=dirty`).
- `git_diff_unstaged`: unstaged working tree diff (`--no-ext-diff --no-textconv --ignore-submodules=dirty`).
- `git_diff_staged`: staged index diff (`--no-ext-diff --no-textconv --cached`).
- `git_diff`: diff against a revision or revision range (`main..feature`, `main...feature`, `HEAD~1`, etc.).
- `git_diff_summary`: structured `DiffSummary` (`files` with `path`, `added`, `deleted`, and `old_path` on renames/copies) matching both JSON text and `structuredContent`.
- `git_log`: commit history with optional `max_count`, `start_timestamp`, and `end_timestamp` filters.
- `git_show`: commit header and first-parent patch, blob contents, or tree listing (`<rev>:<path>`).
- `git_branch`: local, remote, or all branches via `for-each-ref`, with optional `contains` and `not_contains` filters.

## What it cannot do yet

These parts are intentionally left out of Part 1:

- **`--repository` / `-r` confinement is not implemented yet.** Passing `--repository` or `-r` exits immediately with status `1` and one error line on stderr; the server never starts and ignores the flag.
- **No `git_remote` and no URL credential redaction yet.** Until redaction is added, `brisk-git` never returns text from `git`'s stderr to the client; failed `git` commands answer `git <command> failed (exit N)`.
- **No write tools and no MCP prompts.** `git_add`, `git_commit`, `git_reset`, `git_create_branch`, `git_checkout`, `git_merge`, `git_commit_message`, and `git_summarize_changes` are not in Part 1. Calling an absent or unknown tool returns JSON-RPC `-32602`.

## How to start and build

Start over stdio:

```sh
brisk-git
brisk-git --transport stdio
brisk-git --version
```

Build shipped binaries with `BLOOD_CPU=generic` and `--release` (from `tools/git`):

```sh
BLOOD_CPU=generic BLOOD_JOBS=2 blood build --release -o ../../target/brisk-git.exe .
```

Without `BLOOD_CPU=generic`, Blood targets newer processors only (`x86-64-v3`).

## `git` starts per tool and runtime rules

Repository checks (`open_repo`) and leading-`-` flag-injection guards run in-process with **0** `git` starts. A folder is opened only when GitPython's `_LiteralRepo(..., expand_vars=False)` would open it: subdirectories of a repository are refused (no upward search), `~` and `$NAME` are taken literally, drive-less rooted Windows paths (`\path`) inherit the current drive, and bare repositories, linked worktrees, submodules, and `.git` directories work.

| Tool | `git` starts per call | Commands run |
| --- | ---: | --- |
| `git_status` | 1 | `git status` |
| `git_diff_unstaged` | 1 | `git diff` |
| `git_diff_staged` | 1 | `git diff --cached` |
| `git_diff` | 1 | `git diff <target> --` |
| `git_diff_summary` | 1 | `git diff --numstat -z ...` |
| `git_log` | 1 | `git log -z ...` |
| `git_show` | 2 (1 for `:/text`) | `git cat-file -t` (skipped for `:/text`), then `git cat-file blob` / `git ls-tree -z` / `git diff-tree --always --root -r --diff-merges=first-parent -p` |
| `git_branch` | 1 | `git for-each-ref` |

Runtime behavior:

- **Child environment:** `brisk-git` copies its environment, strips `GIT_DIR` and `GIT_WORK_TREE` (so an inherited `GIT_DIR` cannot redirect commands away from `repo_path`), sets `LANGUAGE=C` and `LC_ALL=C`, and appends the five `OUTPUT_CONFIG` settings (`core.pager=cat`, `submodule.recurse=false`, `status.submoduleSummary=false`, `merge.autoStash=false`, `diff.submodule=short`) after any existing `GIT_CONFIG_COUNT` entries.
- **`GIT_CONFIG_COUNT` that is not a number:** If `GIT_CONFIG_COUNT` is set in the server's environment to a non-numeric, empty, negative, or non-UTF-8 value, the tool call fails cleanly with an `isError` message naming `GIT_CONFIG_COUNT` and the server stays alive.
- **Non-UTF-8 environment entries:** Blood's `Command.env` takes UTF-8 strings (`Vec<str>`), so any inherited environment entry whose key or value is not valid UTF-8 is skipped when constructing the child `git` environment.
- **Capture limit:** Child `git` output is capped at `10 MiB` (`10,485,760` bytes). If output exceeds the limit, the call returns an explicit error and never returns a truncated diff or blob.
- **No per-call timeout:** Like the official server, `brisk-git` imposes no timeout on `git`. If the client closes stdin while a call is running, `brisk-git` finishes that call, writes the reply, and then exits `0`.

## Differences from `mcp-server-git` `2026.12.25`

1. **Server identity:** `initialize` reports `serverInfo` `{ "name": "brisk-git", "version": "0.1.0" }`, and `--version` prints `brisk-git 0.1.0 (compatible with mcp-server-git 2026.12.25)`.
2. **Part 1 scope:** Only the eight read-only tools are present; `--repository` is refused at startup; `git_remote`, write tools, and prompts are absent.
3. **No `git` stderr in tool errors:** Failed `git` commands return `git <command> failed (exit N)` without `git`'s stderr text (and without Python MCP SDK's `"Error executing tool <name>: "` prefix). All flag-injection guard messages and parameter validation messages match `server.py`.
4. **Missing and non-repository folder texts:** The texts for a missing folder (`Repository path does not exist: ...`) and for a folder that is not a repository (`Not a valid Git repository: ...`) differ from GitPython's messages.
5. **Commit messages with an explicit `encoding` header (e.g. `ISO-8859-1`):** `git log` / `git diff-tree` with `-c i18n.logOutputEncoding=UTF-8` transcodes the declared commit encoding to UTF-8 (for example, `café`), whereas GitPython ignores the `encoding` header and replaces non-UTF-8 bytes with `U+FFFD`. Commits with raw invalid UTF-8 and no `encoding` header produce `U+FFFD` in both.
6. **Revision syntax read as `git` reads it:**
   - `^rev`, `rev^!`, `rev^@`, `rev^-`, and a full commit ID with extra characters are read as `git` reads them; the official server refuses them.
   - `<sha>-dirty` is rejected by `git` (GitPython's `rev_parse` accepts it in `git_show`).
   - `HEAD:sub/` in `git_diff` / `git_diff_summary(scope="revision")` is accepted by `git diff` (GitPython's `rev_parse` rejects a trailing slash on a diff target).
7. **`:/x..-y` target guard:** `:/x..-y` is refused even when a commit message matches, because the flag-injection range check runs before `git`.
8. **Non-ASCII binary file names in `git_show`:** `git_show` prints the readable name in `Binary files ... differ` when a name is not ASCII (`-c core.quotepath=false`); the official server prints `git`'s octal-escaped form.
9. **Boolean and out-of-range integer arguments:** Whole numbers in string or decimal/exponent form (`"3"`, `" 3 "`, `"3.0"`, `3.0`, `1e2`) are accepted for `context_lines` and `max_count`, but `true` and `false` are refused as numbers, and so are numbers beyond 64 bits.
10. **`.git` marked `bare = true` without format version:** A `.git` folder marked `bare = true` with no repository format version, opened from its parent, gets `git`'s own answer rather than GitPython's error.
11. **Stdio transport only:** `--transport stdio` is accepted; `--transport streamable-http` and unknown options exit `1`.
12. **Quiet, non-blocking stderr and closed stdout:** Nothing is written to stderr on a healthy piped start; CLI startup errors use the shared bounded background stderr writer; any failed stdout write other than `WouldBlock` ends quietly with exit code `0`.
13. **Protocol versions and message limit:** Negotiates MCP `2025-06-18`, `2025-11-25`, and `2026-07-28`; inbound JSON-RPC lines over `10 MiB` receive `-32600`; unknown tool names return `-32602` (`"unknown tool: <name>"`); schema validation errors return concise one-line `isError` text.

## Measured performance (Windows x64)

Measured with `tools/git/tests/test_perf.py` and `tools/git/tests/test_perf_load.py`, each running alone on Windows x64 (`git version 2.55.0.windows.3`, `brisk-git.exe` generic `--release`, `1,130,496` bytes) against `mcp-server-git` `2026.12.25` started with plain Python `3.11.9` (`python -X utf8 -m mcp_server_git`), taking turns. Memory is **private memory** (`PrivateUsage`) of the whole process tree excluding `conhost.exe` (with parent/child creation-time checking). Bare `git` runs the same `git` command(s) directly so wrapper cost is visible.

| Metric | `brisk-git` | Official `2026.12.25` (Python 3.11.9) |
| --- | ---: | ---: |
| Ready (median of 5) | 3.90 ms | 693.16 ms |
| Idle memory (10 s, private, process tree) | 2.29 MiB (1 proc) | 60.64 MiB (2 procs) |
| Real calls across all 8 tools (`test_perf_load.py`) | 1,000 real calls in 29.29 s; private 3.41 -> 3.54 MiB; handles 69 -> 69 | 200 real calls in 18.70 s; private 60.18 -> 60.18 MiB; handles 56 -> 56 |

Per-call median latency (5 alternating rounds) on a small repository (10 files, 5 commits) and a 5,000-file repository (2 commits):

| Tool | Small: `brisk-git` | Small: official | Small: bare `git` | 5,000 files: `brisk-git` | 5,000 files: official | 5,000 files: bare `git` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `git_status` | 26.75 ms | 64.67 ms | 22.61 ms | 50.92 ms | 89.93 ms | 45.76 ms |
| `git_diff_unstaged` | 25.92 ms | 64.71 ms | 21.53 ms | 45.91 ms | 84.72 ms | 40.96 ms |
| `git_diff_staged` | 26.82 ms | 61.52 ms | 20.92 ms | 26.39 ms | 63.81 ms | 21.78 ms |
| `git_diff` (`HEAD~1`) | 28.17 ms | 111.69 ms | 23.67 ms | 46.71 ms | 130.90 ms | 43.50 ms |
| `git_diff_summary` (`HEAD~1`) | 27.38 ms | 109.60 ms | 23.37 ms | 46.86 ms | 129.93 ms | 42.32 ms |
| `git_log` | 25.37 ms | 110.99 ms | 21.72 ms | 25.38 ms | 108.64 ms | 21.75 ms |
| `git_show` (`HEAD`) | 52.61 ms | 125.66 ms | 43.23 ms | 57.11 ms | 137.03 ms | 48.19 ms |
| `git_branch` (`all`) | 24.67 ms | 84.89 ms | 21.32 ms | 26.56 ms | 98.85 ms | 22.16 ms |

`brisk-git` adds roughly 3–6 ms over bare `git` on 1-start tools and 9 ms on 2-start `git_show`; the larger gap against the official server comes from Python/GitPython overhead and extra `git` starts per call. Linux and macOS measurements have not been run yet.

## Credit and notices

`brisk-git` is made for Brisk and implements the read-only interface and behavior of `mcp-server-git` `2026.12.25` by the Model Context Protocol project (a Series of LF Projects, LLC, MIT License). Full third-party notices — including Anomaly Blood (MIT) and musl libc (MIT, for Linux static builds) — are in `tools/git/NOTICES.txt`.
