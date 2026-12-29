# Brisk Git (`brisk-git`)

`brisk-git` is a small, standalone stdio MCP server built for Brisk in Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)). It implements the read-only Git tools from `mcp-server-git` `2026.12.25` (by the Model Context Protocol project) without needing Python or GitPython.

It requires `git` 2.31 or newer on `PATH` (needed for `--diff-merges=first-parent` and `GIT_CONFIG_COUNT`).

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
- **Stopped mid-call by a signal:** If `brisk-git` is stopped by a signal in the middle of a call, the `git` process it started runs on until it finishes. The official server behaves the same way.

## Differences from `mcp-server-git` `2026.12.25`

1. **Server identity:** `initialize` reports `serverInfo` `{ "name": "brisk-git", "version": "0.1.0" }`, and `--version` prints `brisk-git 0.1.0 (compatible with mcp-server-git 2026.12.25)`.
2. **Part 1 scope:** Only the eight read-only tools are present; `--repository` is refused at startup; `git_remote`, write tools, and prompts are absent.
3. **No `git` stderr in tool errors:** Failed `git` commands return `git <command> failed (exit N)` without `git`'s stderr text (and without Python MCP SDK's `"Error executing tool <name>: "` prefix). All flag-injection guard messages and parameter validation messages match `server.py`.
4. **Missing and non-repository folder texts:** The texts for a missing folder (`Repository path does not exist: ...`) and for a folder that is not a repository (`Not a valid Git repository: ...`) differ from GitPython's messages.
5. **Commit messages with an explicit `encoding` header (e.g. `ISO-8859-1`):** `git log` / `git diff-tree` with `-c i18n.logOutputEncoding=UTF-8` transcodes the declared commit encoding to UTF-8 (for example, `café`), whereas GitPython ignores the `encoding` header and replaces non-UTF-8 bytes with `U+FFFD`. Commits with raw invalid UTF-8 and no `encoding` header produce `U+FFFD` in both.
6. **Revision syntax read as `git` reads it:**
   - `^rev`, `rev^!`, `rev^@`, `rev^-`, and a full commit ID with extra characters are read as `git` reads them; the official server refuses them.
   - Revisions such as `main@{yesterday}` work as in `git`. The official server answers with a plain tool error.
   - `<sha>-dirty` is rejected by `git` (GitPython's `rev_parse` accepts it in `git_show`).
   - `HEAD:sub/` in `git_diff` / `git_diff_summary(scope="revision")` is accepted by `git diff` (GitPython's `rev_parse` rejects a trailing slash on a diff target).
7. **`:/x..-y` target guard:** `:/x..-y` is refused even when a commit message matches, because the flag-injection range check runs before `git`.
8. **Non-ASCII binary file names in `git_show`:** `git_show` prints the readable name in `Binary files ... differ` when a name is not ASCII (`-c core.quotepath=false`); the official server prints `git`'s octal-escaped form.
9. **File names containing ` b/` or starting with `--- a`:** In `git_show`, the official server prints a diff header that is not the real name, and for some such commits (such as non-ASCII binary files) answers with a tool error. `brisk-git` matches `git -z`.
10. **Numbers as text, booleans, and range:** Whole numbers in string or decimal/exponent form (`"3"`, `" 3 "`, `"3.0"`, `3.0`, `"1e2"`, `1e2`) are accepted for `context_lines` and `max_count`. Underscore-grouped strings (`"1_000"`), strings with a no-break space, booleans (`true` and `false`), and numbers outside 64-bit signed range are refused.
11. **Trailing space in Windows paths:** On Windows, a folder path with a space at the end is refused. The official server drops the trailing space.
12. **`GIT_COMMON_DIR` in the environment:** `GIT_COMMON_DIR` is read as `git` reads it. With another repository there, `git` and `brisk-git` show the opened repository's commit in `git_log` and `git_show` (or fail with exit 128 when the object is absent there), while the official server shows the other repository's commit.
13. **`.git` marked `bare = true` without format version:** A `.git` folder marked `bare = true` with no repository format version, opened from its parent, gets `git`'s own answer rather than GitPython's error.
14. **Stdio transport only:** `--transport stdio` is accepted; `--transport streamable-http` and unknown options exit `1`.
15. **Quiet, non-blocking stderr and closed stdout:** Nothing is written to stderr on a healthy piped start; CLI startup errors use the shared bounded background stderr writer; any failed stdout write other than `WouldBlock` ends quietly with exit code `0`.
16. **Protocol versions and message limit:** Negotiates MCP `2025-06-18`, `2025-11-25`, and `2026-07-28`; inbound JSON-RPC lines over `10 MiB` receive `-32600`; unknown tool names return `-32602` (`"unknown tool: <name>"`); schema validation errors return concise one-line `isError` text.

## Measured performance

All measurements compare `brisk-git` (`BLOOD_CPU=generic --release`) against `mcp-server-git` `2026.12.25` running on Python, measured on an otherwise idle system. Memory is private memory of the server process tree. Note that the "bare `git`" timings printed by `tools/git/tests/test_perf.py` include the Python test script's own process-launch cost (which on macOS can exceed `brisk-git`'s own time), so bare `git` is omitted below; `brisk-git` runs `git` itself and is not faster than `git`.

### Startup and private memory

| System | Ready: `brisk-git` / official | Idle (10 s): `brisk-git` / official | After 1,000 real calls (`brisk-git`) |
| --- | ---: | ---: | ---: |
| Windows x64 (`git 2.55.0.windows.3`, Python 3.11.9) | 3.90 ms / 693.16 ms | 2.29 MiB / 60.64 MiB | 3.41 to 3.54 MiB (handles 69 -> 69) |
| Linux x86-64 (`git 2.53.0`) | 0.67 ms / 478 ms | 1.13 MiB / 75.24 MiB | 1.21 to 1.24 MiB |
| Mac arm64 (`git 2.54.0`) | 2.32 ms / 295 ms | 2.59 MiB / 73.97 MiB | 2.92 to 2.98 MiB |

On Windows x64, 200 real calls on the official server stayed at `60.18 MiB` private memory (handles `56 -> 56`).

### Median latency per call (small repository, ms, `brisk-git` / official)

| Tool | Windows x64 (`git 2.55.0.windows.3`) | Linux x86-64 (`git 2.53.0`) | Mac arm64 (`git 2.54.0`) |
| --- | ---: | ---: | ---: |
| `git_status` | 26.75 / 64.67 | 1.8 / 3.1 | 8.6 / 10.9 |
| `git_diff` | 28.17 / 111.69 | 2.3 / 7.2 | 9.3 / 29.4 |
| `git_log` | 25.37 / 110.99 | 1.8 / 6.5 | 8.6 / 28.7 |
| `git_show` | 52.61 / 125.66 | 3.6 / 12.0 | 17.0 / 33.4 |
| `git_branch` | 24.67 / 84.89 | 1.6 / 4.4 | 8.1 / 19.4 |

### Additional Windows x64 tool and 5,000-file repository medians (ms, `brisk-git` / official)

Measured with `tools/git/tests/test_perf.py` (5 alternating rounds on Windows x64, `git 2.55.0.windows.3`, small repo = 10 files / 5 commits, large repo = 5,000 files / 2 commits):

| Tool | Small repo | 5,000-file repo |
| --- | ---: | ---: |
| `git_status` | 26.75 / 64.67 | 50.92 / 89.93 |
| `git_diff_unstaged` | 25.92 / 64.71 | 45.91 / 84.72 |
| `git_diff_staged` | 26.82 / 61.52 | 26.39 / 63.81 |
| `git_diff` (`HEAD~1`) | 28.17 / 111.69 | 46.71 / 130.90 |
| `git_diff_summary` (`HEAD~1`) | 27.38 / 109.60 | 46.86 / 129.93 |
| `git_log` | 25.37 / 110.99 | 25.38 / 108.64 |
| `git_show` (`HEAD`) | 52.61 / 125.66 | 57.11 / 137.03 |
| `git_branch` (`all`) | 24.67 / 84.89 | 26.56 / 98.85 |

The latency gap against the official server comes from Python/GitPython overhead and extra `git` starts per call.

## Credit and notices

`brisk-git` is made for Brisk and implements the read-only interface and behavior of `mcp-server-git` `2026.12.25` by the Model Context Protocol project (a Series of LF Projects, LLC, MIT License). Full third-party notices — including Anomaly Blood (MIT) and musl libc (MIT, for Linux static builds) — are in `tools/git/NOTICES.txt`.
