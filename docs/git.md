# Bloody Tools Git (`bloody-tools-git`)

`bloody-tools-git` is a small, standalone stdio MCP server built for Bloody Tools in Blood `0.0.23` (by [Anomaly](https://github.com/anomalyco/blood)). It implements the read-only Git tools from `mcp-server-git` `2026.12.25` (by the Model Context Protocol project) without needing Python or GitPython.

It requires `git` 2.31 or newer on `PATH` (needed for `--diff-merges=first-parent` and `GIT_CONFIG_COUNT`).

> **Trust warning:** A repository you do not trust is not safe to open with `bloody-tools-git`. Just like running `git` directly, `git` reads the repository's own configuration (such as `core.fsmonitor`, filters, and drivers), which can start programs.

## What it does

`bloody-tools-git` exposes nine read-only tools in the same order and with the same names, descriptions, JSON Schemas, `outputSchema`, and annotations as `mcp-server-git` `2026.12.25`:

- `git_status`: working tree status (`--ignore-submodules=dirty`).
- `git_diff_unstaged`: unstaged working tree diff (`--no-ext-diff --no-textconv --ignore-submodules=dirty`).
- `git_diff_staged`: staged index diff (`--no-ext-diff --no-textconv --cached`).
- `git_diff`: diff against a revision or revision range (`main..feature`, `main...feature`, `HEAD~1`, etc.).
- `git_diff_summary`: structured `DiffSummary` (`files` with `path`, `added`, `deleted`, and `old_path` on renames/copies) matching both JSON text and `structuredContent`.
- `git_log`: commit history with optional `max_count`, `start_timestamp`, and `end_timestamp` filters.
- `git_show`: commit header and first-parent patch, blob contents, or tree listing (`<rev>:<path>`).
- `git_branch`: local, remote, or all branches via `for-each-ref`, with optional `contains` and `not_contains` filters.
- `git_remote`: the remotes with their fetch and push URLs, like `git remote -v`, with credentials hidden.

It has no write tools and no MCP prompts. `git_add`, `git_commit`, `git_reset`, `git_create_branch`, `git_checkout`, `git_merge`, `git_commit_message`, and `git_summarize_changes` are absent. Calling an absent or unknown tool returns JSON-RPC `-32602`.

## How to start and build

Start over stdio:

```sh
bloody-tools-git
bloody-tools-git --repository path/to/repo
bloody-tools-git --transport stdio
bloody-tools-git --version
```

`--repository` can also be written `-r path` or `--repository=path`. Use it once.

Build shipped binaries with `BLOOD_CPU=generic` and `--release` (from `tools/git`):

```sh
BLOOD_CPU=generic BLOOD_JOBS=2 blood build --release -o ../../target/bloody-tools-git.exe .
```

Without `BLOOD_CPU=generic`, Blood targets newer processors only (`x86-64-v3`).

## Limit the server to one repository: `--repository`

With `--repository`, every tool call must name that repository or a folder inside it. Without it, a call may name any repository this user can read.

At the start:

- A subfolder is accepted and means the repository it belongs to. A link is followed once, at the start.
- `bloody-tools-git` remembers the resolved path and the identity the file system gives that folder.
- It does not start (one line on stderr, exit `1`) if the path does not exist, is not in a repository, is inside a `.git` folder, has no folder identity, or has a list separator (`;` on Windows, `:` elsewhere) in its own path.

Before each tool call:

- The folder at the remembered path must still be the same folder. If it was removed, replaced, or swapped for a link or junction, every call is refused until you restart the server.
- Links and `..` in `repo_path` are resolved first. The result must be the root or lie below it. Folders are compared by identity, so letter case and Windows short names do not matter, and `repo-evil` does not pass for `repo`.
- `git` starts in the path that was checked, with one exception. When the call names a git directory itself, `git` starts where that directory says its files are: the folder above a `.git` folder, or the worktree of a `.git/worktrees/<name>` folder.
- A folder that is itself a git directory (it holds `HEAD`, `objects`, and `refs`) can be made of ordinary tracked files, so it can arrive with a clone. The folder its `gitdir` file names, the folder its `commondir` file names, and what `git` finds in the folder it starts in must all be inside the root. The next section lists what else it may hold. If `git` would start in another folder, and that one holds a `gitdir` file but no `.git`, the call is refused, because that file could name yet another place. If anything fails, the call gets the refusal for an outside path, before any `git` starts. `<root>/.git`, `<root>/.git/modules/<name>`, and `<root>/bare.git` work. `<root>/.git/worktrees/<name>` works only when that worktree is inside the root.
- A folder is refused when the path of the folder above it holds a list separator, because `git` could climb there (see below).
- Anything that cannot be resolved, read, or compared is refused.
- A path longer than 4,096 bytes or with more than 256 separators is refused as outside before it is looked up, because looking up a deep path that does not exist takes long. This counts the full path, for `repo_path` and for every path named in a file that `bloody-tools-git` checks. For the path in a `.git` file, only the text written there is counted.
- A path outside gets the same refusal whether it exists or not.
- A missing path inside the root, unless it is too long (see above), is not refused as outside: it answers `Repository path does not exist: ...`. The part that exists is resolved, and the rest is added as written. If that rest still holds a `.` or `..` part, as in `<root>/missing/../sub`, the path is refused as outside, on every system.
- On Windows, a network path on another computer is refused without asking that computer, because asking can send it your login. This covers the path as the call writes it. A link inside the root that leads to another computer is followed, as in the official server. Paths that Windows opens under another name (`\\?\`, `\\.\`, and `\??\` forms, a part ending in a dot or a space, `name:stream`) are refused too.

### When a call names a git directory

These checks run when the path in the call is itself a git directory (a bare repository, a `.git` folder, or a folder in one), not when it is a normal repository folder with a `.git` in it. They cover the named folder, the folder with its shared data, and the folder `git` starts in.

For every git directory except a root that is a bare repository itself:

- `config` and `config.worktree` must be readable, valid UTF-8, and at most 1 MiB. A value over more than one line, `[include]`, and `[includeIf]` are refused, and so are settings whose names take more than 4 MiB together. A `core.worktree` must lead inside the root.
- Each line in `objects/info/alternates` must name a folder inside the root. The same goes for the stores that such a store borrows from, up to 32 in all. More than 32 such lines in all these stores together are refused, even if they repeat. A quoted line and any line in `objects/info/http-alternates` are refused.
- In `core.worktree`, alternates, `commondir`, and `gitdir`, a `..` after a folder name is refused, because `git` and Windows do not always agree on what it means after a link.
- `HEAD`, `config`, `index`, `refs`, `objects`, and the other main parts may be links only if they lead inside the root.

`git` never checks out a path with a `.git` part, so a git directory without one can be ordinary tracked files. That includes the folder of a normal repository itself: with `<root>/.git` there, the other files in `<root>` came with the clone. It also includes what a worktree placed inside `.git` has checked out. Such a folder, for example `<root>/bare.git`, must also pass these. So must the folder its `commondir` file names, even one in `.git`. Only a root that is a bare repository itself is trusted there as well, because its own worktrees share its data:

- It holds no symbolic link, junction, or special file at any depth, not even one that leads inside. The same goes for the stores it borrows from. One call looks through at most 100,000 files and folders in all these folders together, and more are refused. What lies in several of them, such as in a store inside another store, counts each time.
- Its settings are only those an ordinary bare repository has: the basic `core.*` ones, `remote.*` addresses, `branch.*`, `gc.*`, `receive.*`, and the like. Everything else is refused. That covers settings that start programs (`core.fsmonitor`, `core.hooksPath`, `core.sshCommand`, `diff.external`, `filter.*`, `credential.*`, `gpg.*`), read other files (`core.attributesFile`, `mailmap.file`), or fetch missing objects (`extensions.partialClone`, `remote.*.promisor`).
- `core.worktree` is refused even when it leads inside. With a work tree, a tracked `index` can make `git diff` show any file on the disk, and a tracked hook can run.
- `extensions.refStorage` may only be `files`, because other values can name a folder. A bare repository that uses `reftable` can therefore not be named, unless it is the root.

`bloody-tools-git` recognizes a worktree inside `.git` by its own `.git` file. Do not check files out into a folder inside `.git` in a way that leaves none, such as `git --work-tree=.git/x checkout`: such files are taken for `git`'s own.

A bare repository of your own inside the root that is refused can be used by starting a server with `--repository` on it.

What `--repository` does not do:

- **It limits the path a call names, not what `git` reads for a normal repository.** When a call names a folder with a `.git` in it, or a bare repository that is the root, `git` follows that repository's own settings. A `.git` file, a submodule, `core.worktree`, and shared object stores (alternates) can then lead `git` outside the folder. None of these can come with a clone alone: `git` does not check out `.git`.
- Setting `safe.bareRepository=explicit` in your own `git` configuration makes `git` itself refuse such tracked folders, and every bare repository with them.
- **It is not a sandbox.** `git` still obeys the `.git/config` of the repository, which can start programs. A repository folder that you copied or unpacked, `.git` included, is not safe to open. See the trust warning above.
- Other repositories inside the root can be read.
- Someone who can change folders while a call runs could swap one between the check and the start of `git`. The official server has the same gap.
- The folder identity is a number that a file system may give to a new folder after the old one is deleted. `bloody-tools-git` cannot notice that.
- `--repository` has been tested on Windows only so far. The Linux build compiles but has not been run.
- On Windows only symbolic links and junctions count as links.

## `git` does not climb to a parent repository, with one exception

`git` normally looks in the folders above when it does not accept the repository it is started in. A damaged repository inside another one would then answer with the outer one's data. `bloody-tools-git` sets `GIT_CEILING_DIRECTORIES` to the parent of the folder `git` runs in, with and without `--repository`, and replaces an inherited value.

**The exception:** `git` has no way to name a folder whose path holds a list separator (`;` on Windows, `:` elsewhere). If the parent's path holds one, the nearest folder above without one is used, and `git` can climb as far as that. A damaged repository in `a;b/outer/inner` can then answer with the data of `outer`. With `--repository`, such a root and such a call are refused, so this happens only without a limit.

## What is hidden in URLs

`git_remote` and all error texts replace credentials with `<redacted>`, by the rules of the official server:

| In the URL | Shown |
| --- | --- |
| `https://user:password@host/r` or `https://token@host/r` | `https://<redacted>@host/r` |
| `ssh://user:password@host/r` | `ssh://user:<redacted>@host/r` (an SSH user name stays) |
| `?name=value` | `?name=<redacted>` in `git_remote`; `?<redacted>` and nothing after it in an error |
| `#fragment` | `#<redacted>` |
| `ext::command`, `http::user@host/r`, and other helper addresses that are not URLs | `ext::<redacted>` |

**Not hidden:**

- **Path parts.** A token in `https://host/token/r.git` cannot be told apart from a folder name.
- **A password with `/` in it**, as in `https://user:pa/ss@host/r`. The `/` ends the host part, so the rest reads as a path. Write it as `%2F`.
- **Addresses without `scheme://`.** `git@host:org/r.git` is shown whole, and so is `user:password@host:path`. SSH does not take a password from such an address, so do not write one there. An address with a single slash (`https:/user:password@host/r`), and one that `insteadOf` turns into `token@host/r`, are shown whole too.
- **Text from other programs.** Credential helpers, hooks, and SSH commands can write anything to stderr, and `git` can repeat such a setting (`core.sshCommand`, for example). `bloody-tools-git` hides only what looks like a URL and the configured remote addresses. It removes `git`'s trace switches from the environment (see "Runtime behavior"), but trace settings in your system or user `git` configuration (`trace2.*`) stay on.
- **Content from the repository.** Files, diffs, commit messages, and branch names are shown as they are.

`git_remote` refuses to list anything when a configured URL holds a line break, and shows a line it cannot read as `<redacted>`. A credential in a remote's name is hidden like one in a URL. If a remote has a `vcs` setting, its URL is shown as `<redacted>`.

A failed command answers `git <command> failed (exit N): <git's message>`. Credentials are hidden first, then the text is cut to 2,000 characters. `git`'s message is left out when:

- the configured remote addresses cannot be read completely, so `bloody-tools-git` cannot know what to hide; or
- a helper address that is not a URL holds a space, a control character, `%`, `'`, `!`, or a character that is not ASCII, or is longer than 1,000 bytes. `git` can repeat such an address in pieces or changed, where a search does not find it; or
- a remote has a `vcs` setting, or the old `remotes` or `branches` folder in the git directory holds anything or cannot be listed. `git` then uses addresses that the settings do not show as such.

A remote's name counts as an address as well, because `git` uses it as one when the remote has no URL.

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
| `git_remote` | 3 | `git config -z --get-regexp ...`, `git remote`, `git remote -v` |

A failed command with a message from `git` adds one `git config` start, to read the addresses to hide.

Runtime behavior:

- **Child environment:** `bloody-tools-git` copies its environment, strips `GIT_DIR` and `GIT_WORK_TREE` (so an inherited `GIT_DIR` cannot redirect commands away from `repo_path`), strips every variable that starts with `GIT_TRACE` and `GIT_CURL_VERBOSE` (trace output repeats addresses in a form that cannot be searched), sets `GIT_CEILING_DIRECTORIES` (see above), `LANGUAGE=C` and `LC_ALL=C`, and appends the five `OUTPUT_CONFIG` settings (`core.pager=cat`, `submodule.recurse=false`, `status.submoduleSummary=false`, `merge.autoStash=false`, `diff.submodule=short`) after any existing `GIT_CONFIG_COUNT` entries.
- **`GIT_CONFIG_COUNT` that is not a number:** If `GIT_CONFIG_COUNT` is set in the server's environment to a non-numeric, empty, negative, or non-UTF-8 value, the tool call fails cleanly with an `isError` message naming `GIT_CONFIG_COUNT` and the server stays alive.
- **Non-UTF-8 environment entries:** Blood's `Command.env` takes UTF-8 strings (`Vec<str>`), so any inherited environment entry whose key or value is not valid UTF-8 is skipped when constructing the child `git` environment.
- **Capture limit:** Child `git` output is capped at `10 MiB` (`10,485,760` bytes). If output exceeds the limit, the call returns an explicit error and never returns a truncated diff or blob.
- **No per-call timeout:** Like the official server, `bloody-tools-git` imposes no timeout on `git`. If the client closes stdin while a call is running, `bloody-tools-git` finishes that call, writes the reply, and then exits `0`.
- **Stopped mid-call by a signal:** If `bloody-tools-git` is stopped by a signal in the middle of a call, the `git` process it started runs on until it finishes. The official server behaves the same way.

## Differences from `mcp-server-git` `2026.12.25`

1. **Server identity:** `initialize` reports `serverInfo` `{ "name": "bloody-tools-git", "version": "0.1.0" }`, and `--version` prints `bloody-tools-git 0.1.0 (compatible with mcp-server-git 2026.12.25)`.
2. **Scope:** Only the nine read-only tools are present; write tools and prompts are absent.
3. **Tool error texts:** Failed `git` commands return `git <command> failed (exit N): <git's message>`, cut to 2,000 characters. The official server shows GitPython's text with the whole command line, uncut. The Python MCP SDK's `"Error executing tool <name>: "` prefix is left out. All flag-injection guard messages and parameter validation messages match `server.py`.
4. **Missing and non-repository folder texts:** The texts for a missing folder (`Repository path does not exist: ...`) and for a folder that is not a repository (`Not a valid Git repository: ...`) differ from GitPython's messages.
5. **Commit messages with an explicit `encoding` header (e.g. `ISO-8859-1`):** `git log` / `git diff-tree` with `-c i18n.logOutputEncoding=UTF-8` transcodes the declared commit encoding to UTF-8 (for example, `café`), whereas GitPython ignores the `encoding` header and replaces non-UTF-8 bytes with `U+FFFD`. Commits with raw invalid UTF-8 and no `encoding` header produce `U+FFFD` in both.
6. **Revision syntax read as `git` reads it:**
   - `^rev`, `rev^!`, `rev^@`, `rev^-`, and a full commit ID with extra characters are read as `git` reads them; the official server refuses them.
   - Revisions such as `main@{yesterday}` work as in `git`. The official server answers with a plain tool error.
   - `<sha>-dirty` is rejected by `git` (GitPython's `rev_parse` accepts it in `git_show`).
   - `HEAD:sub/` in `git_diff` / `git_diff_summary(scope="revision")` is accepted by `git diff` (GitPython's `rev_parse` rejects a trailing slash on a diff target).
7. **`:/x..-y` target guard:** `:/x..-y` is refused even when a commit message matches, because the flag-injection range check runs before `git`.
8. **Non-ASCII binary file names in `git_show`:** `git_show` prints the readable name in `Binary files ... differ` when a name is not ASCII (`-c core.quotepath=false`); the official server prints `git`'s octal-escaped form.
9. **File names containing ` b/` or starting with `--- a`:** In `git_show`, the official server prints a diff header that is not the real name, and for some such commits (such as non-ASCII binary files) answers with a tool error. `bloody-tools-git` matches `git -z`.
10. **Numbers as text, booleans, and range:** Whole numbers in string or decimal/exponent form (`"3"`, `" 3 "`, `"3.0"`, `3.0`, `"1e2"`, `1e2`) are accepted for `context_lines` and `max_count`. Underscore-grouped strings (`"1_000"`), strings with a no-break space, booleans (`true` and `false`), and numbers outside 64-bit signed range are refused.
11. **Trailing space in Windows paths:** On Windows, a folder path with a space at the end is refused. The official server drops the trailing space.
12. **`GIT_COMMON_DIR` in the environment:** `GIT_COMMON_DIR` is read as `git` reads it. With another repository there, `git` and `bloody-tools-git` show the opened repository's commit in `git_log` and `git_show` (or fail with exit 128 when the object is absent there), while the official server shows the other repository's commit.
13. **`.git` marked `bare = true` without format version:** A `.git` folder marked `bare = true` with no repository format version, opened from its parent, gets `git`'s own answer rather than GitPython's error.
14. **Stdio transport only:** `--transport stdio` is accepted; `--transport streamable-http` and unknown options exit `1`.
15. **Quiet, non-blocking stderr and closed stdout:** Nothing is written to stderr on a healthy piped start; CLI startup errors use the shared bounded background stderr writer; any failed stdout write other than `WouldBlock` ends quietly with exit code `0`.
16. **Protocol versions and message limit:** Negotiates MCP `2025-06-18`, `2025-11-25`, and `2026-07-28`; inbound JSON-RPC lines over `10 MiB` receive `-32600`; unknown tool names return `-32602` (`"unknown tool: <name>"`); schema validation errors return concise one-line `isError` text.
17. **`git`'s message is left out more often:** In the three cases listed under "What is hidden in URLs". For some of these addresses the official server returns the credential.
18. **More hidden credentials:** `bloody-tools-git` also hides the whole address that a rewrite makes from two settings, an address that is a remote's name, a credential in a name that `git_remote` lists, and the URL of a remote with a `vcs` setting. The official server shows these. It also passes `GIT_TRACE*` and `GIT_CURL_VERBOSE` on to `git`; `bloody-tools-git` does not.
19. **`git` does not climb to a parent repository**, except where a parent path holds a list separator. The official server sets no `GIT_CEILING_DIRECTORIES`.
20. **`--repository` at the start:** Every refusal exits `1` with one line; the official server exits `0` for some. A repeated `--repository` is refused; the official server uses the last one. `-rpath` without a space is refused. `bloody-tools-git` also refuses a root without a folder identity, one whose path holds a list separator, one written as `\\?\` or `\\.\`, and a bare repository whose configuration does not say `bare = true`.
21. **No `instructions` with `--repository`:** The official server names the allowed repository in its `initialize` answer.
22. **Paths with `--repository`:** The refusal shows `repo_path` as it was sent; the official server shows it with Windows separators. On Windows, a `..` after a link is applied after following the link, and paths that Windows opens under another name are refused. A path that cannot be resolved, such as a link that leads to itself, gets the refusal for an outside path; the official server answers `Invalid path: ...`, which tells that something is there. A `..` after a missing part is refused; the official server applies it to the text on Windows. A folder whose parent path holds a list separator is refused.
23. **Git directories with `--repository`:** A call that names a git directory is refused when its `gitdir` or `commondir` file leads outside the root (which includes `<root>/.git/worktrees/<name>` of a worktree outside) or has a `..` after a folder name, and when its links, settings, or object stores do not pass the checks under "When a call names a git directory". The official server follows all of these.

## Tests

`tools/git/tests/test_safety.py` checks everything above about `--repository`, credentials, and `git_remote`, side by side with the real official server. Set `OFFICIAL_GIT_PYTHON` to a Python that has `mcp-server-git` `2026.12.25`. It has been run on Windows only.

## Measured performance

All measurements compare `bloody-tools-git` (`BLOOD_CPU=generic --release`) against `mcp-server-git` `2026.12.25` running on Python, measured on an otherwise idle system. Memory is private memory of the server process tree. Note that the "bare `git`" timings printed by `tools/git/tests/test_perf.py` include the Python test script's own process-launch cost (which on macOS can exceed `bloody-tools-git`'s own time), so bare `git` is omitted below; `bloody-tools-git` runs `git` itself and is not faster than `git`.

### Startup and private memory

| System | Ready: `bloody-tools-git` / official | Idle (10 s): `bloody-tools-git` / official | After 1,000 real calls (`bloody-tools-git`) |
| --- | ---: | ---: | ---: |
| Windows x64 (`git 2.55.0.windows.3`, Python 3.11.9) | 3.90 ms / 693.16 ms | 2.29 MiB / 60.64 MiB | 3.41 to 3.54 MiB (handles 69 -> 69) |
| Linux x86-64 (`git 2.53.0`) | 0.67 ms / 478 ms | 1.13 MiB / 75.24 MiB | 1.21 to 1.24 MiB |
| Mac arm64 (`git 2.54.0`) | 2.32 ms / 295 ms | 2.59 MiB / 73.97 MiB | 2.92 to 2.98 MiB |

On Windows x64, 200 real calls on the official server stayed at `60.18 MiB` private memory (handles `56 -> 56`).

### Median latency per call (small repository, ms, `bloody-tools-git` / official)

| Tool | Windows x64 (`git 2.55.0.windows.3`) | Linux x86-64 (`git 2.53.0`) | Mac arm64 (`git 2.54.0`) |
| --- | ---: | ---: | ---: |
| `git_status` | 26.75 / 64.67 | 1.8 / 3.1 | 8.6 / 10.9 |
| `git_diff` | 28.17 / 111.69 | 2.3 / 7.2 | 9.3 / 29.4 |
| `git_log` | 25.37 / 110.99 | 1.8 / 6.5 | 8.6 / 28.7 |
| `git_show` | 52.61 / 125.66 | 3.6 / 12.0 | 17.0 / 33.4 |
| `git_branch` | 24.67 / 84.89 | 1.6 / 4.4 | 8.1 / 19.4 |

### Additional Windows x64 tool and 5,000-file repository medians (ms, `bloody-tools-git` / official)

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

`git_remote`, `--repository`, and the credential rules came after these measurements, with a binary of `1,219,584` bytes. Measured the same way with three remotes (median of 40 alternating calls): `git_remote` takes 49.70 ms, the official server 89.22 ms, and the three bare `git` commands 37.58 ms. With `--repository`, a call takes about 0.7 ms longer (measured with the `1,262,592`-byte binary). The checks on git directories add nothing measurable to a call that names a normal repository folder. Against that binary, a call that names `.git` takes about 3 ms longer, a small bare repository about 1.5 ms, and one with 6,400 loose objects in 256 folders about 48 ms (`git_branch`, median of 40 alternating calls).

## Credit and notices

`bloody-tools-git` is made for Bloody Tools and implements the read-only interface and behavior of `mcp-server-git` `2026.12.25` by the Model Context Protocol project (a Series of LF Projects, LLC, MIT License). Full third-party notices — including Anomaly Blood (MIT) and musl libc (MIT, for Linux static builds) — are in `tools/git/NOTICES.txt`.
