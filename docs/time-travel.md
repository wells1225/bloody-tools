# Time-travel tool calls

Use `--record DIR` to keep a local history of tool calls. You can inspect a result, restore files, and try different arguments on a new branch.

Recording is off by default. The store can contain full arguments, replies, file contents, and paths, including sensitive data. The offline timeline can expose the same information. Keep both private. Only replay stores you trust.

## Try a different result

Start in an empty directory with `bloody-tools` on your path. Create an empty folder named `project`. Leave `history` for Bloody Tools to create beside it.

```sh
bloody-tools --root project --record history write draft.txt first --apply
bloody-tools replay list history
bloody-tools replay show history 1
bloody-tools --root project --allow-write replay retry history 1 --set content=second --name alternate
bloody-tools replay diff history main alternate
bloody-tools --root project --allow-write replay checkout history main
```

The first command creates `project/draft.txt` with the text `first`. The retry restores the state before call 1, then creates the file with `second` on `alternate`. The diff shows both versions. Checkout restores `first`.

Run `bloody-tools replay ui history` and open `history/timeline.html` locally. Select a branch and call to see the arguments, result, and file changes. Copy a retry command to your terminal to run it. The page works offline and never executes commands.

## Configure recording

Choose a separate store for each workspace. The store and workspace cannot contain each other. Relative store paths start at the process's working directory. File arguments to tools start at `--root`.

For a single CLI call, set the limit when creating the store.

```sh
bloody-tools --root project --record reads --record-max-bytes 16777216 read draft.txt
```

For JSON lines, start an RPC process and send one request per line. Use `call` in place of `rpc` for a single request.

```sh
bloody-tools --root project --record reads --record-max-bytes 16777216 rpc
```

```json
{"tool":"read","args":{"path":"draft.txt"}}
```

For MCP, set absolute paths in the client configuration. Replace the paths with your own. On Windows, use paths such as `C:/work/project` and `C:/history/project`.

```json
{
  "mcpServers": {
    "bloody-tools": {
      "command": "bloody-tools",
      "args": [
        "mcp", "--root", "/srv/project",
        "--record", "/srv/history/project",
        "--record-max-bytes", "33554432"
      ]
    }
  }
}
```

MCP records tool calls, including failures. Initialization and tool listings stay out of the log. Stop the recorder before changing the store from another process. Only one writer can hold `store.lock`.

## Inspect and replay

Run `bloody-tools replay COMMAND STORE` from a terminal. Use `bloody-tools help replay` for syntax and `--json` for structured replies. Options with values accept both `--branch main` and `--branch=main` forms.

| Command and arguments | Result |
| --- | --- |
| `list STORE [--branch B]` | Calls in sequence order, including inherited calls and recording gaps |
| `show STORE SEQ [--branch B]` | Arguments, response, and file diffs for one call |
| `branches STORE` | Branch tips, parents, current workspace position, bytes used, and limit |
| `diff STORE A B` | First divergence, changes to calls and results, and file differences between tips |
| `rewind STORE SEQ [--branch B]` | Workspace immediately before the selected call |
| `retry STORE SEQ [--branch B] [--name NEW]` | A new branch with the selected call retried |
| `checkout STORE BRANCH` | Workspace at the selected branch tip |
| `delete STORE BRANCH` | Remove an inactive leaf branch and its head checkpoint |
| `gc STORE [--max-bytes N]` | Remove unreferenced blobs and optionally change the limit |
| `ui STORE [--out FILE]` | Write a self-contained HTML timeline, by default `STORE/timeline.html` |

Call numbers start at 1. The default branch is the one currently reflected in the workspace. Recording after a rewind automatically forks when the position is behind the tip. Automatic names start at `b1`. Choose up to 64 ASCII letters, digits, hyphens, or underscores for a branch name. Start with a letter or digit.

### Permissions and retry options

Recording adds no permissions. Replay never prompts for approval. A missing capability returns `denied`. For `rewind`, `retry`, and `checkout`, pass the original `--root` and `--allow-write`, even when retrying a read. Add `--allow-git` for Git, `--allow-system` for `health` or `top`, and `--blood DIR` for Blood data commands. These flags also apply to later calls you choose to replay.

By default a retry runs only the selected call. Change its arguments with one of the following approaches.

- Replace the entire object with `--args '{"path":"draft.txt"}'`.
- Patch individual fields with `--set path=draft.txt`, `--set-json start=2`, or `--unset end`. Repeat these options as needed. Keys must be nonempty. Values passed to `--set` are strings.

Use `--replay-downstream` to continue through later calls. Replay stops at the first failure. Earlier successful changes on the new branch remain. With `--rebind-expect`, a later single-match `edit` may use the current file digest when the original digest matched the recorded input and the old text still occurs exactly once. This option never updates a `write` or an `edit --all`.

Bloody Tools never sends backend, browser, scraping, or uncertain calls again. The default `--externals stub` uses the recorded result, including a recorded failure. Use `--externals skip` to record a skipped call and continue. Neither mode accepts changes to the selected external call's arguments.

### Restore limits

Only applied native `write` and `edit` calls supply file snapshots. A rewind can remove a file created by a call. It cannot undo outside effects. Reads and diagnostics run against current data when retried, so their results can change.

Restore checks tracked files for unrecorded changes. Save your work before using `--force` with `rewind`, `retry`, or `checkout`. This option checkpoints the current tracked files and allows replacement. It does not bypass capability checks or repair missing history.

Windows uses private file access rules and can refuse changes to locked files. Linux and macOS create private store files with mode `0600` and directories with mode `0700`. On case-insensitive Windows and macOS volumes, alternate case spellings of an existing file share a baseline. The normal [workspace change limits](commands.md#changes) still apply.

## Manage storage

The default cap is 32 MiB (33,554,432 bytes). The minimum is 512 bytes, and the initial `store.json` must fit. Use `--record-max-bytes N` only with `--record`. For an existing store, omit the flag or repeat its current limit.

```sh
bloody-tools replay branches history
bloody-tools replay delete history alternate
bloody-tools replay gc history --max-bytes 67108864
```

Deletion takes effect immediately. You cannot delete `main`, the current branch, or a parent with children. Delete children first. Garbage collection keeps blobs referenced by logs, baselines, or checkpoints. It never discards calls to meet a smaller cap. An exported timeline is a separate snapshot. Regenerate it after changes.

Store maintenance does not require the recorded workspace as `--root`. To keep the timeline outside the cap, use `--out FILE` outside the store and both the active and recorded workspaces. The parent folder must already exist. Inside the store, only top-level HTML files are valid outputs.

If recording runs out of space, the tool call can still succeed. A recording gap prevents reliable restore and blocks garbage collection. Delete a gap-marked branch only if it is an inactive leaf you can discard. Otherwise keep the incomplete store for inspection and start a new one. Raising the limit cannot reconstruct missing calls.

If `pending.json` exists, maintenance stops. Open the store with the original workspace and `--allow-write` for recovery before continuing. Keep the journal intact.

## Reproduce the benchmark

From the source tree, build the executable and run the measurement example. Use `target/release/bloody-tools.exe` as the executable on Windows.

```sh
cargo build --release --locked -j 2
cargo run --release --locked -j 2 --example measure_time_travel -- target/release/bloody-tools 5
```

The final argument sets the trial count. [The example](../examples/measure_time_travel.rs) alternates recording on and off for synthetic RPC and MCP sessions. It reports JSON for each workload and measures replay operations and store size in temporary directories.
