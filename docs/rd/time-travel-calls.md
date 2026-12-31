# Time-Travel for Tool Calls (`bloody-tools` 1.0 R&D)

- **Branch:** `rd/time-travel-calls` (based on `3dd6093`, post-rename to Bloody Tools)
- **Status:** Phase 1 Design Document (revised after Astra `codex/gpt-6.3-astra` cross-check; updated with spike and benchmark evidence in Phases 2–3)
- **Feature Flag:** OFF by default (`--record <DIR>` to capture; `bloody-tools replay ...` to inspect/rewind/retry)
- **Hard Invariant:** **Zero human approval prompts or approval commands anywhere.** Safety comes exclusively from Bloody Tools' static capability flags (`--allow-write`, `--allow-git`, `--allow-system`, `--allow-browser`, `--browser`, `--firecrawl`, `--blood`, `--catalog`) and workspace boundary checks (`src/workspace.rs`, `src/change.rs`).

---

## 1. Project Compass & Skill Eval

**Skill Eval (`project-compass`):**
- **Why:** Adding call snapshotting and replay touches the hot execution path (`cli.rs`, `protocol.rs`, `change.rs`) of a latency- and memory-obsessed Rust binary (`82–165 µs` median RPC call, `~1–2 MiB` idle RAM). Before writing code, we need explicit trade-off principles, measurable overhead budgets, guardrails, and clear ship/cut criteria for 1.0.
- **What:** Produce this design doc, cross-check with Astra (`codex/gpt-6.3-astra`), run a real feasibility spike (Phase 2), and build/benchmark a flagged prototype (Phase 3) with a go/no-go verdict for 1.0.

### Design Principles (PROPOSED for this R&D track)
1. **Prefer zero cost when off over ambient capture** when `--record` is omitted, because Bloody Tools' primary promise is sub-millisecond dispatch and `~1–2 MiB` idle memory. *Exception:* None.
2. **Prefer targeted pre/post file CAS inside `change::finish` over whole-workspace snapshots** when recording native calls, because native read calls never mutate files and `change::finish` already holds the validated original bytes, proposed bytes, canonical workspace-relative path, and SHA-256 digests (`src/change.rs`). *Exception:* Opaque external backend calls cannot declare file targets statically and are explicitly labeled `external_effect`.
3. **Prefer non-destructive branching + recoverable multi-file checkpoints over in-place truncation** when rewinding and retrying, because the core user outcome is retrying an earlier call with modified parameters **without losing downstream work**. *Exception:* Explicit `replay gc` invoked by the user to reclaim unreferenced blobs.
4. **Prefer static capability checks and structured errors over interactive prompts or implicit privilege escalation** on every path, because Tyler's hard rule forbids approval prompts and recorded instructions must not inherit implicit write/git/system authority. *Exception:* None (pass/fail criterion).
5. **Prefer zero new Cargo dependencies (`--locked` preserved)** over convenience crates, because Bloody Tools already ships `serde`, `serde_json`, `sha2`, `similar`, and `tempfile`, and release size/auditability matter.

### Goals & Measurable Outcomes
- **Intended User:** Developer debugging a multi-step agent workflow running through `bloody-tools` (`mcp`, `rpc`, `call`, or CLI).
- **Primary Outcome:** Turn post-mortem log reading into deterministic rewind, parameter edit, branch retry, and diff comparison without losing downstream file edits or re-running expensive LLM turns just to test a tool parameter fix.

| Metric | Baseline (flag OFF) | Target (flag ON) | Measurement Method | Guardrail |
| --- | --- | --- | --- | --- |
| Flag-OFF RPC call latency | Measured per host | Regression `<= 3%` (within noise) | Matched pairs via `examples/measure_time_travel.rs` | Zero extra I/O when OFF |
| Flag-ON read call overhead | Same as OFF | `< 250 µs` added median per call | 500+ RPC read calls OFF vs ON (alternating) | No file copying on read calls; no `store.json` rewrite per call |
| Flag-ON `write`/`edit` apply overhead | Measured baseline | `< 1.5 ms` added median per call (small file) | 200+ RPC edit/write calls OFF vs ON | Exact SHA-256 pre/post match captured inside `change::finish` |
| Disk cost per read call | 0 B | `< 1 KiB` median (small response) | Total store bytes after 500 calls | Hard store cap default `32 MiB` covering logs + metadata + blobs |
| Disk cost per repeated `write`/`edit` | 0 B | Deduplicated via SHA-256 CAS | Repeated edits across branches | Never exceeds `max_store_bytes`; never drops recovery data |
| Rewind + edit + retry time | Manual git/log surgery | `< 20 ms` for 20-call session | End-to-end spike & benchmark | Original branch 100% recoverable |
| Approval prompts | 0 | 0 | Static audit + closed-stdin tests | Pass/fail: any prompt = fail |

**What would justify NOT shipping in 1.0:**
- Recording adds `> 2 ms` median to native read calls, or breaks `--locked` / existing tests.
- Real agent sessions mostly mutate files via shell tools outside Bloody Tools, making Bloody Tools' workspace view too incomplete to trust on rewind without frequent drift conflicts.
- Multi-file rewind/recovery complexity balloons beyond maintainable bounds relative to user value.

---

## 2. Prior Art & Honest Novelty Assessment

### Prior Art Survey

| System / Category | What It Captures | Rewind & Edit-Retry Capability | Gaps Relative to Bloody Tools |
| --- | --- | --- | --- |
| **LangGraph Checkpointers** (`SqliteSaver`/`PostgresSaver`) | Graph state, message arrays, node transitions per super-step | Supports `get_state_history`, `update_state`, replay, and fork | Framework-locked (Python/JS LangGraph apps only); does **not** snapshot or restore local workspace files on disk. |
| **Cursor Checkpoints / Claude Code `/rewind` / Aider git commits** | Workspace file state per chat turn (or per assistant edit) | Restores workspace files to an earlier conversation turn | Coarse turn granularity, coupled to one IDE/agent harness; cannot edit one tool call's JSON arguments and replay a single call or downstream tool chain from CLI. |
| **Git / Jujutsu (`jj`) / ZFS / APFS CoW** | Full working-tree snapshots | Instant tree restore and branching | Unaware of MCP/RPC tool boundaries, parameters, results, or backend stubs; running `git` per tool call pollutes `.git` and adds tens of ms per call; CoW is filesystem-specific (not portable across Windows NTFS + Linux ext4 + macOS APFS). |
| **MCP Debug Proxies** (`MCP Inspector`, `mcpscope`, `agentsense`) | Wire-level JSON-RPC requests/responses | Traffic inspection, fixture export, offline mock replay | Treats the local workspace as an uncaptured black box; cannot roll back file writes or preserve downstream file edits across branches. |
| **Process/Workflow Time-Travel** (`rr`, WinDbg TTD, `Temporal`, `Restate`) | CPU/syscall traces or durable workflow event histories | Exact instruction or workflow replay | `rr`/TTD cannot edit high-level tool parameters and re-execute cleanly; Temporal/Restate require SDK integration and don't snapshot arbitrary workspace files. |

### Honest Novelty Assessment
- **What is NOT novel:** Append-only JSONL event logs, SHA-256 content-addressed file blobs, DAG branches, recovery journals, and unified text diffs are standard, well-understood primitives.
- **What IS genuinely distinctive in Bloody Tools:**
  1. **Unified tool-host + file-mutation layer:** Because `bloody-tools` is simultaneously the MCP/RPC dispatcher AND the native file-editing engine (`write`/`edit` with mandatory `expect` SHA-256 preconditions and `Workspace` path containment), capturing pre/post snapshots directly inside `change::finish` gives **sub-millisecond, per-call, zero-duplicate-I/O, cross-platform** (Windows, macOS, Linux) workspace time-travel without kernel hooks, CoW filesystems, or touching `.git`.
  2. **Harness-agnostic:** Any agent or script talking to `bloody-tools mcp`, `rpc`, `call`, or CLI gets time-travel for free without changing agent code.
  3. **Non-destructive DAG branching + `expect`-aware downstream replay + static-capability safety:** Retrying call `#k` with edited arguments preserves the original timeline and workspace head, stubs or skips non-idempotent backend calls (honoring `AGENTS.md`'s *"Never retry a call that may have reached a backend"*), and optionally rebinds `expect` digests on unique-match downstream `edit` calls.

### Explicit Limitations (Honest Boundaries)
1. **Unobserved external edits:** If an agent edits files through a separate shell tool (`bash`/`powershell`) or IDE outside Bloody Tools, those edits are not recorded. On rewind/checkout, Bloody Tools detects SHA-256 drift and returns a structured `conflict` error (never silently clobbering unrecorded work, and never prompting; `--force` snapshots the drifted bytes into the departing checkpoint before restoring).
2. **Opaque backend MCP servers:** Calls proxied to `--catalog` backends (`ExternalEffect`) may mutate external APIs, databases, or files outside Bloody Tools' visibility. In accordance with `AGENTS.md` (*"Never retry a call that may have reached a backend"*), replay **never re-invokes** previously dispatched backend calls — it supports only `stub` (default, replay recorded result) or `skip`.
3. **Tool-level replay, not LLM-loop replay:** Bloody Tools does not own the LLM conversation loop. Replaying tests tool-level counterfactuals (e.g., fixing a `grep` regex, `edit` replacement, `csv` filter, or `write` payload) and downstream tool chains.
4. **Native Rust recorder (not Blood):** Recording runs on every call in the hot path (`~100 µs`). Spawning a Blood subprocess per call (`~14 ms` per `docs/performance.md`) would add ~140x latency, so the recorder belongs in-process in Rust while enforcing Blood's static capability model.

---

## 3. Architecture & On-Disk Store Format

### Activation & Store Boundary (OFF by Default)
- **CLI / Session flags:**
  - `--record <DIR>`: Enable time-travel recording into `<DIR>` (one store directory = one timeline DAG). Created with private permissions (`change::private_dir` on Windows, `0o700` on Unix).
  - `--record-max-bytes <N>`: Optional hard byte ceiling for the entire store (default: **32 MiB**, `33_554_432` bytes; covers logs, metadata, checkpoints, pending journal, and unique blobs).
- **When `--record` is omitted:** `Workspace.recorder` is `None`. Existing CLI, `call`, `rpc`, and `mcp` outputs, schemas, exit codes, and latency remain completely unchanged.
- **Outside-workspace requirement:** `--record <DIR>` MUST reside **outside** the canonical workspace root (checked via canonicalization + link/alias traversal, rejecting any spelling inside `--root`). This prevents recursive self-reads/writes, prevents workspace tools (`ls`/`find`/`grep`/`edit`) from observing or mutating store data, and matches Bloody Tools' trust boundary.
- **Single-writer lock (`store.lock`):** Every mutating store operation (recording session, `rewind`, `retry`, `checkout`, `gc`) acquires an exclusive non-blocking file lock (`try_lock`) on `<STORE>/store.lock` (a dedicated stable lockfile that is never replaced/renamed). Concurrent writers fail immediately with structured `conflict`.

### Store Layout
```text
<STORE>/
  store.lock                 # Stable lockfile held exclusively by active recorder / replay mutator
  store.json                 # Schema v1, canonical workspace_root, materialized position, branches, baselines
  pending.json               # Present ONLY during an in-flight multi-file workspace restoration (recovery journal)
  blobs/
    <aa>/<sha256-hex>        # Content-addressed raw bytes (file snapshots, oversized args/results > 8 KiB)
  branches/
    main.jsonl               # Append-only call records for initial recorded timeline
    b1.jsonl                 # Forked branch from parent before fork_before_seq
    ...
  checkpoints/
    main-head.json           # Snapshot of touched workspace files captured when departing main
    b1-head.json             # Same when departing b1
```

### Core Data Model

1. **`store.json` (`StoreMeta`):**
   - `version: u32` (`1`)
   - `workspace_root: String` (canonicalized `--root` at store creation; replay mutators reject canonical root mismatches!)
   - `max_store_bytes: u64` (default `33_554_432`)
   - `materialized: MaterializedPos` — **separated from branch tip!**
     - `branch: String` (e.g. `"main"`)
     - `applied_through_seq: u64` (`0` = before seq 1; `N` = after seq `N` on `branch`)
   - `baselines: BTreeMap<String, FileState>` — **first observed preimage for every workspace-relative path ever mutated in the store** (including `Absent` for files created by recorded calls). This guarantees that switching from `b1` (which created a branch-only file `only_b1.txt`) back to `main` knows `only_b1.txt` was `Absent` on `main` and cleanly deletes it!
   - `branches: BTreeMap<String, BranchMeta>`:
     - `parent: Option<String>`
     - `fork_before_seq: Option<u64>` (1-based seq on `parent` where this branch diverged; calls `< fork_before_seq` are inherited from `parent`, recursively clipping every ancestor at its child's `fork_before_seq`!)
     - `created_unix_ms: u64`
     - `tip_seq: u64` (0 if empty; recovered from valid JSONL tail on open)
     - `has_gap: bool` (`true` if budget exhaustion skipped recording a blob/effect on this branch; blocks rewind across incomplete history)
     - `head_checkpoint: Option<String>` (filename in `checkpoints/` holding verified state of touched paths at departure)

2. **One Recording Owner Per Logical Invocation:**
   Every tool invocation passes through ONE outer recording choke point (`timetravel::record_invocation`), never double-recording between `protocol::invoke` and `execute()`:

   | Entry point | Recording boundary | Transport label |
   | --- | --- | --- |
   | Direct native CLI (`cli.rs`) | Around `execute()` in `cli::dispatch` | `"cli"` |
   | Direct backend CLI (`cli.rs`) | Around `ws.backends.call()` in `cli::dispatch` | `"cli"` |
   | `call` / `rpc` (`protocol.rs`) | Outer `protocol::rpc` / `invoke` boundary | `"call"` / `"rpc"` |
   | Compact MCP (`bloody_tools_run`, `bloody_tools_help`, `bloody_tools_*`) | Outer `BloodyTools::call` boundary | `"mcp"` |
   | Full MCP (`bloody_tools_*`, backend tools) | Outer `BloodyTools::call` boundary | `"mcp"` |
   | MCP lifecycle (`initialize`, `notifications/initialized`, `ping`, `tools/list`) | Excluded (not tool calls) | — |

   - `change::finish` (when `apply == true && changed`) captures the file effect directly from its already-validated `original` and `new` strings and canonicalized `ws.relative(path)`:
     1. Stages preimage blob (if file existed) BEFORE `persist()` runs.
     2. Runs `persist()`.
     3. Stages postimage blob and attaches the `FileEffect` to the active call's effect slot (or records `outcome_unknown` if uncertain).
     - **Zero duplicate file reads, zero TOCTOU window between snapshot and write!**
   - Denied calls, invalid calls, backend `isError`, and `outcome_unknown` are all recorded cleanly.

3. **Call Record (`branches/<branch>.jsonl`, one JSON object per line):**
   ```json
   {
     "seq": 3,
     "branch": "main",
     "ts_unix_ms": 1798740000123,
     "transport": "mcp",
     "tool": "edit",
     "mcp_name": "bloody_tools_edit",
     "effect": "workspace_write",
     "args_inline": {"path": "app.rs", "old": "v1", "new": "v2", "apply": true, "expect": "..."},
     "args_blob": null,
     "ok": true,
     "error_code": null,
     "outcome_unknown": false,
     "duration_us": 412,
     "result_inline": {"ok": true, "truncated": false, "data": {"applied": true}},
     "result_blob": null,
     "file_effects": [
       {
         "path": "app.rs",
         "before": {"exists": true, "sha256": "...", "bytes": 48, "blob": "..."},
         "after":  {"exists": true, "sha256": "...", "bytes": 48, "blob": "..."}
       }
     ],
     "recording_gap": false,
     "replay_origin": null
   }
   ```
   - **Hot-path performance:** Sequence counters (`next_seq`) and `tracked_store_bytes` live in memory during `rpc`/`mcp` sessions; appending a call writes ONE JSONL line without rewriting `store.json`! `store.json` is rewritten only on structural changes (new branch, new baseline entry, checkpoint/materialized change, or clean session shutdown). On open, any trailing truncated JSONL line is detected and safely ignored/trimmed before continuing.
   - **Large args & results (`> 8 KiB`):** Both `args` (note direct `write --stdin` accepts up to `2 MiB`!) and `result` (up to `1 MiB`) spill to CAS `blobs/` via `args_blob` / `result_blob` when `> 8 KiB`, deduplicating large inputs/outputs automatically.
   - **Budget exhaustion:** Total store bytes (logs + metadata + checkpoints + pending + unique blobs) are tracked against `max_store_bytes`. If writing a blob/record would exceed the cap, live tool execution **still succeeds**, `recording_gap: true` is marked on the call and branch, and subsequent rewinds refuse to cross incomplete history with `incomplete_history`. Recovery data (`pending.json`, departing checkpoints) is never dropped to satisfy the cap.

4. **Recursive Ancestor Resolution & Recoverable Multi-File Restoration:**
   - **Lineage resolution `resolve_lineage(branch, through_seq)`:**
     - Recursively collects calls from `parent` clipped to `0..fork_before_seq`, then appends `branch`'s own calls up to `through_seq`.
     - Works for arbitrary depth (including grandchild `b2` forked from `b1` at a seq *before* `b1`'s fork from `main`!).
   - **Expected state at `(branch, through_seq)`:**
     - For every path `p` in `store.baselines` (the union of all paths ever mutated in the store):
       - Walk `resolve_lineage(branch, through_seq)` in order; if any call has a `FileEffect` for `p`, take the last `after` state; otherwise take `store.baselines[p]`.
   - **Preflight + `pending.json` Recoverable Restoration (for `rewind`, `retry`, `checkout`):**
     1. Acquire `store.lock`. If `pending.json` exists from an interrupted prior operation, automatically roll back / recover using `pending.json` before proceeding (or expose explicit status if recovery itself hits a conflict).
     2. Verify canonical `--root` equals `store.workspace_root`.
     3. Verify static capability `--allow-write` is enabled (zero approval prompts — exit `4` `denied` otherwise!).
     4. Verify no `has_gap` on the involved branch lineage.
     5. Compute the full target state map `target[p]` for the union of all touched paths in the store + departing checkpoint.
     6. **Preflight every path before touching disk:**
        - Validate `ws.path(p, true)` (no `..`, no symlinks/reparse points, no `.git`, no reserved Windows names).
        - Verify every required destination blob exists in `blobs/` AND recompute its SHA-256 to reject corrupted blobs.
        - Read current workspace state of `p` (`Absent` or regular file + SHA-256); compare against current materialized expected state `expected_now[p]`. On mismatch without `--force`, fail cleanly with `conflict` listing drifted path(s) — zero files modified!
        - For files to be replaced, run `change::replaceable(&abs_path)` to check locks/permissions/xattrs/ACLs up front.
        - For files to be deleted (target is `Absent` and file currently exists), verify regular file + non-readonly + `try_lock` + `Handle` identity + digest.
     7. Snapshot departing branch head checkpoint (`checkpoints/<from_branch>-head.json`) including any `--force`-preserved drifted bytes in CAS.
     8. Persist `pending.json` (containing `from_materialized`, `to_materialized`, and exact per-file recovery preimages) atomically with `sync_all()`.
     9. Apply all file updates/creations/deletions (using `change::replace()`, `persist_noclobber()`, and guarded delete with identity/lock/digest checks). If any step fails mid-apply (e.g., concurrent lock on file 2 of 3), immediately roll back already-applied files from `pending.json` and return a structured error!
     10. Commit updated `store.json` (`materialized = target_pos`, updated checkpoints) atomically and remove `pending.json`.
   - **Auto-fork if recording from a historical position:**
     - If a user runs `replay rewind DIR 2` (so `materialized = (main, 1)` while `main.tip_seq = 5`) and then runs a new recorded command with `--record DIR`, the recorder detects `applied_through_seq < tip_seq` and automatically forks a new branch `bN` at `fork_before_seq = applied_through_seq + 1` before appending the new call — preserving `main` untouched!

---

## 4. CLI & Minimal Local UI Surface

All subcommands live under `bloody-tools replay <SUBCOMMAND> <STORE> ...` (plus global `--record <DIR>`, `--record-max-bytes <N>` for capture). Every subcommand supports `--json` and **none** ever prompt stdin.

| Command | Required Static Capability | Description |
| --- | --- | --- |
| `bloody-tools --record DIR [--record-max-bytes N] rpc\|mcp\|call\|<TOOL>` | Normal tool flags | Runs normally while recording calls + targeted file snapshots into `DIR` (must be outside `--root`). |
| `bloody-tools replay list DIR [--branch B]` | Read-only | Lists effective lineage of calls on `B` (default materialized branch): seq, origin branch, tool, effect class, ok/error, duration, touched files. |
| `bloody-tools replay show DIR <SEQ> [--branch B]` | Read-only | Shows full call record: resolved args, resolved result, file pre/post hashes, and unified diff of any file effect. |
| `bloody-tools replay branches DIR` | Read-only | Lists all branches, parent/fork points, tip seqs, gap flags, and current materialized `(branch, applied_through_seq)`. |
| `bloody-tools replay diff DIR <BRANCH_A> <BRANCH_B>` | Read-only | Compares call outcomes and final workspace file diffs between two branches. |
| `bloody-tools replay rewind DIR <SEQ> [--branch B] [--force]` | `--allow-write` | Recoverably restores workspace files to state right before `<SEQ>` on `B`, updating `materialized = (B, SEQ - 1)` without modifying `B`'s call history. |
| `bloody-tools replay retry DIR <SEQ> [--branch B] [--name NEW] [--args JSON \| --set K=V \| --set-json K=JSON \| --unset K] [--replay-downstream] [--rebind-expect] [--externals stub\|skip] [--force]` | `--allow-write` (+ tool's own static flag if `git`/`system`/`browser`/`firecrawl`/`blood`) | Rewinds to before `<SEQ>` (preserving current head), forks new branch `NEW` (default `b1`, `b2`, ...), executes `<SEQ>` with modified args, and optionally replays downstream calls `SEQ+1..=tip`. |
| `bloody-tools replay checkout DIR <BRANCH> [--force]` | `--allow-write` | Checkpoints current materialized state and restores `<BRANCH>`'s tip workspace files. |
| `bloody-tools replay ui DIR [--out FILE]` | Read-only | Generates a self-contained zero-dependency HTML timeline/branch/diff viewer (default `<STORE>/timeline.html`). Static file — zero open ports, zero CSRF surface. |
| `bloody-tools replay gc DIR [--max-bytes N]` | Store write | Prunes unreferenced CAS blobs (never touching referenced baselines, checkpoints, or branch logs) and reports reclaimed bytes. |

### Downstream Replay Rules (`--replay-downstream`)
- Replays calls `SEQ+1..=tip` from the parent branch onto the newly forked branch sequentially:
  - `pure_read`: re-executes live against the new workspace state (subject to current static capability flags).
  - `workspace_write` (`write`/`edit`):
    - If `args.expect` matches current file SHA-256 (e.g. disjoint file, or file unaffected by `K'`), executes directly.
    - If `args.expect` is stale:
      - Default (strict): stops downstream replay and reports `diverged` (`conflict`) with the exact call seq.
      - With `--rebind-expect`: permitted **ONLY** for `edit` with `all=false` (unique-match edit). Whole-file `write`, `edit` with `all=true`, and file creation stay strict to prevent silent clobbering. Records `original_expect` and `rebound_expect` in `replay_origin`. Stops on first failure (`not_found`, `ambiguous`, `conflict`, `denied`).
  - `external_effect` (backend MCP tools, `browse`, `scrape`, or any call with `outcome_unknown: true`):
    - `--externals stub` (default): copies recorded result onto the new branch with `replay_origin.mode = "stubbed"` without contacting any external backend.
    - `--externals skip`: marks call skipped (`replay_origin.mode = "skipped"`).
    - **No live backend replay:** honors `AGENTS.md`'s rule never to retry a call that may have reached a backend.

### Static Capability Checks (Zero Approval Prompts)
- `replay` does **NOT** inherit direct CLI's implicit `permissions.direct = true` shortcut!
- Mutating replay commands (`rewind`, `retry` when modifying workspace or running `Access::Change`, `checkout`) require `--allow-write` explicitly.
- Re-executing recorded `git`, `system`, `browser`, `firecrawl`, or `blood` tools requires their corresponding startup flags (`--allow-git`, `--allow-system`, `--allow-browser`/`--browser`, `--firecrawl`, `--blood`).
- Validation checks branch names (`^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`), rejects path traversal, verifies CAS SHA-256 integrity on read, and returns structured exit codes (`2` invalid/other, `3` conflict/precondition, `4` denied) with **zero stdin reads or prompts**.

---

## 5. Module Layout (Smallest Clean Change)

- `src/timetravel/mod.rs`: `Recorder` (optional on `Workspace`), store lock (`store.lock`), `StoreMeta`, `MaterializedPos`, `BranchMeta`, `CallRecord`, `FileEffect`, `FileState`, CAS blob read/write with integrity & budget accounting, JSONL append + tail recovery, `record_invocation` outer choke point.
- `src/timetravel/replay.rs`: Recursive lineage resolution, baseline + expected-state synthesis, preflight & `pending.json` recoverable restoration, guarded file deletion, `list`, `show`, `branches`, `diff`, `rewind`, `retry` (arg patching + downstream replay + strict `--rebind-expect`), `checkout`, `gc`, CLI argument parser for `bloody-tools replay`.
- `src/timetravel/ui.rs`: Self-contained zero-dependency HTML/CSS/JS timeline, branch switcher, call inspector, inline unified file diffs, branch diff view, and copyable `bloody-tools replay retry` commands.
- Minimal hooks in existing files:
  - `src/lib.rs`: `mod timetravel;`, pass optional active-effect capture slot into `execute`.
  - `src/workspace.rs`: `pub recorder: Option<crate::timetravel::Recorder>` + outside-workspace validation for `--record DIR`.
  - `src/change.rs`: capture pre/post `FileEffect` directly inside `change::finish` (staging preimage before `persist()`, committing after success) + expose `persist_new` / guarded delete helper for replay restoration.
  - `src/protocol.rs`: route `call`, `rpc`, and `mcp` tool invocations through the single outer `record_invocation` boundary (skipping protocol lifecycle messages).
  - `src/cli.rs`: parse `--record`, `--record-max-bytes`, reject `--record` on `setup`/`switch`, route `bloody-tools replay ...`, and wrap direct CLI tool & backend invocations in `record_invocation`.

---

## 6. Phased Verification Plan

- **Phase 1 (Complete):** Design doc written and cross-checked by Astra (`codex/gpt-6.3-astra`); all P0/P1 findings integrated.
- **Phase 2 (Feasibility Spike):**
  - Implement core `Recorder` + `store.lock` + `baselines` + `pending.json` recovery + `replay list/show/branches/rewind/retry/checkout`.
  - Execute a real recorded `rpc` + `mcp` session in a synthetic temp workspace: record reads/writes/edits, rewind, edit arguments, retry on `b1`, replay downstream, create a branch-only file on `b1`, checkout `main` (confirm branch-only file removed and original bytes restored), checkout `b1` (confirm restored), fork grandchild `b2` before `b1`'s divergence, and test recovery when a second target file is locked.
- **Phase 3 (Prototype + UI + Benchmarks + Tests):**
  - Complete `diff`, `ui`, `gc`, budget cap & `recording_gap` handling, large args/results CAS spill.
  - Build `tests/time_travel.rs` (cross-checked by Astra) covering every dispatch route, preview/no-op writes, external drift & deletion, stale/missing `expect`, `--rebind-expect` restrictions (`edit` unique vs `all=true` vs `write`), Windows aliases/reparse points, wrong roots, interrupted JSONL tails, `pending.json` crash recovery, concurrent writers, corrupt/missing blobs, budget exhaustion, and closed-stdin static capability denials.
  - Build `examples/measure_time_travel.rs` measuring flag-OFF regression, flag-ON median/p95/p99 latency (reads, writes, edits, RPC, MCP, rewind/retry), and exact disk cost per call (with full temp cleanup).
  - Append measured results and final 1.0 ship/defer verdict below, verify full suite (`cargo fmt`, `cargo clippy`, `cargo test`, `cargo build --release`), and push `rd/time-travel-calls`.
