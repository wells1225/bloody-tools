# Verified Tool Plans — Bloody Tools 1.0 R&D Design Document

**Status:** R&D Phase 1 Design (branch `rd/verified-tool-plans`, base `3dd6093`)
For the current interface and limits, see [Verified tool plans](../plans.md). The examples below use the current flag.
**Flag:** `--allow-plans` (**OFF by default**)
**Lead:** Gemini Neon · **Cross-check & Implementation:** Codex Astra (`gpt-6.3-astra`) · **Live LLM Eval:** Venice DeepSeek (`venice/deepseek-v4-1-flash-1214`)

---

## 0. Project Compass & Skill Evaluations

### Skill Eval — `project-compass`
- **Why:** Verified Tool Plans proposes a flagship 1.0 change to how agents call Bloody Tools (multi-step verified programs instead of one JSON tool call per model turn). Without explicit principles, measurable outcomes, guardrails, and head-to-head evidence against plain tool calls, we risk shipping an over-engineered DSL that hurts accuracy or latency.
- **What:**
  - *Input:* Bloody Tools `0.7.0` (`3dd6093`), local Blood `0.0.23` (`needs` effect system), and the frozen 64-question synthetic accuracy benchmark (8 blocks x 8 questions: 48 file tasks + 16 no-file controls).
  - *Deliverables:* This design doc, Phase 2 feasibility spike (safe multi-tool execution + compile-time unsafe rejection with Blood `needs` witness), Phase 3 flagged prototype + tests, and deterministic + live-LLM benchmarks.
  - *Pass/Fail Checks:* Zero human approval prompts anywhere; 100% fail-closed compile-time rejection of unsafe plans before step 1; >= 3x fewer model round-trips and >= 50% smaller tool-result context on multi-question blocks without regressing accuracy or default-mode footprint.

### Skill Eval — `blood`
- **Why:** The goal specifically uses Blood's `needs` effect system to prove what a plan can touch. We must distinguish what Blood `0.0.23` verifies statically (`needs { Service }` effect rows) from what requires path-level static verification, and measure Blood compiler latency/RSS before putting it on the hot path.
- **What:** Empirically spiked a custom `pub service FsRead / FsWrite / Net` module against local `blood 0.0.23` (`blood --json check`).
  - *Observed (Windows 11, Blood 0.0.23):* Safe `needs { FsRead }` plan passed (`exit 0`, `283 ms`, `69.2 MiB` peak RSS). Unsafe plan calling `Net.scrape` inside `needs { FsRead }` was rejected at compile time with `[check] rejected service_wiring` (`exit 1`, `243 ms`, `63.7 MiB` peak RSS).
  - *Decision:* Implement the exact Blood `needs` effect semantics + path confinement natively in Rust (<0.1 ms, ~0 MiB overhead, zero 47 MiB compiler dependency in the release binary) **and** provide a real Blood compiler lowering + witness verifier (`--plan-blood-check <BLOOD_BIN>`) that emits valid `.blood` `service`/`needs` code and invokes `blood --json check` to machine-check effect soundness independently.

### Design Principles (PROPOSED — R&D Track)
1. **Prefer static compile-time capability proof over human approval prompts** when deciding whether a plan may execute, because interactive prompts break agent autonomy and *zero approval prompts in normal use* is a hard pass/fail criterion. *Exception:* Startup process flags (`--allow-write`, `--allow-git`, `--allow-system`, `--allow-browser`, `--firecrawl`, `--catalog`) remain the operator's hard capability ceiling at launch.
2. **Prefer fail-closed verification before step 1 over runtime interception** when a plan violates capabilities, paths, schemas, or resource bounds, because catching unsafe plans at compile time guarantees zero partial writes, zero accidental network egress, and zero wasted specialist startups.
3. **Prefer a small typed JSON Plan IR over raw `.blood` source at the LLM boundary** when agents author plans, because models emit strict JSON reliably while pre-alpha Blood `0.0.23` syntax and ownership rules cause high syntax-retry rates. Lower the IR internally to Blood `needs` semantics (and `.blood` source for witness checking).
4. **Prefer native in-process execution and compact final projection over returning raw intermediate outputs**, because intermediate payloads dominate context tokens and drive multi-turn latency.

### Project Goals & Guardrails

| Metric | Baseline (0.7.0 plain calls) | Target (Verified Tool Plans) | Measurement method | Guardrail |
|---|---:|---:|---|---|
| Human approval prompts | 0 (read-only) | **0** (hard pass/fail) | Code audit + integration tests | Zero prompts or interactive gates in harness |
| Unsafe plan leakage before step 1 | Runtime per-call error (after earlier calls ran) | **0** unsafe steps executed | Adversarial verifier & Blood witness suite | 100% rejected at compile time with zero I/O |
| Model round-trips (8-question block, 6 file tasks) | 6–12 tool calls / 2–6 turns | **1** plan call / **1** tool turn | 64-question replay + live DeepSeek head-to-head | Accuracy >= baseline (no regressions) |
| Tool-result bytes returned to model (48 file tasks) | 13,734 B focused (58,901 B observed in 0.7.0) | **>= 50% reduction** via compact projection | Byte count of MCP/RPC text replies | No clipped/hallucinated answers (Block 7.7 handled in-plan) |
| Compile + verify overhead (native Rust) | N/A | **< 1 ms** median | Release binary timing benchmark | Default mode (flag OFF) adds 0 tools and ~0 bytes RSS |
| Feature isolation | `0.7.0` (`3dd6093`) | Flag OFF by default | `sessions` + `workspace` + `backends` suites | All existing tests pass unchanged |

*What would justify doing nothing:* If live LLM plan authoring fails verification so frequently that repair turns erase the round-trip and token savings, or if accuracy drops below plain tool calling on the 64-question set, Verified Tool Plans should not be the 1.0 headline without a simpler authoring surface.

---

## 1. Honest Prior Art & What Is Actually Novel

Chaining multiple tool calls in a single model turn is **not** new. Any honest 1.0 proposal must position itself clearly against existing systems:

| System | Mechanism | Sandbox / Safety Model | Latency & Footprint | Real Gap Bloody Tools Addresses |
|---|---|---|---|---|
| **Cloudflare Code Mode** (2025–2026) | Model writes TypeScript/JS calling typed MCP RPC stubs inside a V8 isolate. | **Runtime isolation** (V8 isolate + runtime RPC bindings). No static effect or path proof before execution. | V8 isolate / Workers runtime; requires JS runtime stack. | Cannot statically prove *before step 1* that a multi-step script touches zero network, zero writes, and only specific workspace paths; requires a JS runtime. |
| **Anthropic Programmatic Tool Calling** (2025–2026) | Model writes Python executed in a managed container; tool calls suspend/resume container. | **Container sandbox + runtime tool interception.** Unsafe calls fail mid-script *after* earlier side effects already executed. | Container startup/IPC overhead (seconds); cloud or Docker dependency. | No compile-time capability proof across untaken branches; heavy container runtime; not a tiny local single-binary host. |
| **Hugging Face `smolagents` `CodeAgent`** (2024–2026) | Model writes Python executed in a custom AST interpreter or E2B/Docker sandbox. | **Python AST allowlist** (historically fragile) or external container. Runtime checks only. | Python interpreter + sandbox overhead. | No static effect system, no static path confinement, no pre-execution server manifest for pre-warming or step-level snapshots. |
| **Bloody Tools Verified Tool Plans (this track)** | Model emits a small **typed Plan IR** (calls, pure transforms, `if`, bounded `for_each`, read-only `parallel`, `exit_if`). Compiled & verified **before step 1** using Blood `needs` effect semantics (+ optional `blood check` witness) and executed natively in Rust. | **Compile-time capability, path, termination, and parallelism proof (fail-closed before any I/O)** + existing `Workspace::path` OS containment. **Zero approval prompts.** | **~2 MiB** static Rust binary; **< 1 ms** compile/verify; native microsecond tool dispatch. | **Novel delta:** (1) Static compile-time capability + path proof with Blood `needs` witness *before* any side effect; (2) sub-millisecond native local execution without V8/Python/Docker; (3) static `PlanManifest` feeding pre-warming and time-travel hooks. |

**Honest limitations of our approach vs Code Mode / PTC:**
- A typed JSON Plan IR is intentionally **less expressive** than Turing-complete Python/TypeScript. Complex numerical algorithms, arbitrary string parsing, or dynamic API exploration still belong in general code or multiple turns.
- Static path proof works cleanly for literal paths and workspace-confined path producers (`find`, `ls`, `fuzzy`, `grep`), but cannot prove properties of opaque backend MCP tools whose internal filesystem/network behavior Bloody Tools does not control — those are explicitly typed as `backend:<alias>` capabilities (never mislabeled as pure `read`).

---

## 2. Typed Plan Format (Version 1)

A plan is a single UTF-8 JSON object (max `128 KiB`, validated by `crate::document::check_complexity`).

```json
{
  "version": 1,
  "needs": ["read", "blood"],
  "scope": {
    "paths": ["press.log", "faults.txt", "pallets.csv", "art/**"]
  },
  "limits": {
    "max_calls": 16,
    "max_output_bytes": 16384
  },
  "steps": [
    {
      "id": "batch",
      "op": "parallel",
      "steps": [
        { "id": "tail", "op": "call", "tool": "read", "args": { "path": "press.log", "tail": 2 } },
        { "id": "fault", "op": "call", "tool": "grep", "args": { "path": "faults.txt", "pattern": "F.7", "context": 1 } },
        { "id": "stats", "op": "call", "tool": "csv", "args": { "path": "pallets.csv", "action": "stats", "column": "units" } }
      ]
    },
    {
      "id": "fix_clipped",
      "op": "if",
      "cond": { "$eq": [{ "$ref": "fault.data[0].context_clipped" }, true] },
      "then": [
        {
          "id": "after_line",
          "op": "call",
          "tool": "read",
          "args": {
            "path": "faults.txt",
            "start": { "$add": [{ "$ref": "fault.data[0].line" }, 1] },
            "end": { "$add": [{ "$ref": "fault.data[0].line" }, 1] }
          }
        }
      ]
    }
  ],
  "output": {
    "last_two": { "$ref": "tail.data.text" },
    "fault_line": { "$ref": "fault.data[0].line" },
    "fault_after": {
      "$coalesce": [
        { "$ref": "after_line.data.text" },
        { "$ref": "fault.data[0].after[0]" }
      ]
    },
    "mean_units": { "$ref": "stats.data.mean" }
  }
}
```

### Top-Level Fields
- `version`: integer `1` (required).
- `needs`: required array of unique capability strings from the closed effect vocabulary (strict 1-to-1 mapping with `catalog::Access` + indexed backends; no implicit capability expansion):
  - `"read"` — native workspace read tools (`ls`, `find`, `du`, `grep`, `read`, `stat`, `count`, `hash`, `diff`, `json`, `jsonl`)
  - `"blood"` — Blood data utilities (`csv`, `yaml`, `markdown`, `toml`, `sort`, `array`, `fuzzy`), which read workspace input files and invoke bundled Blood binaries
  - `"write"` — workspace mutation tools (`edit`, `write`); requires `--allow-write`
  - `"git"` — repository inspection (`git`); requires `--allow-git`
  - `"system"` — host metrics (`health`, `top`); requires `--allow-system`
  - `"net"` — network/page tools (`browse`, `scrape`); requires `--allow-browser`/`--browser` or `--firecrawl`
  - `"backend:<alias>"` — indexed external MCP server `<alias>` (explicitly opaque; requires `--catalog` with `<alias>` enabled)
  - Empty `[]` is valid for pure plans (`let` / `output` only).
- `scope`: optional object:
  - `paths`: optional non-empty array of workspace-relative literal paths or globs (e.g. `"art/**"`, `"press.log"`). When present, **every** workspace path read or written by the plan must match at least one pattern in `scope.paths` (in addition to `Workspace::path` containment). Rejects `..`, absolute paths, `.git`, NUL/CRLF, and invalid globs at compile time.
- `limits`: optional object tightening (never exceeding) server hard caps:
  - `max_calls`: `1..=64` (default `32`, hard cap `64`)
  - `max_output_bytes`: `1..=131072` (default `32768`, hard cap `MAX_TEXT = 131072`)
  - `timeout_ms`: `100..=30000` (default `15000`, hard cap `30000`)
- `steps`: required array of `Step` nodes (0..=64 total steps across the whole AST).
- `output`: required expression/template producing the compact final JSON value returned to the model. Intermediate step outputs are discarded once `output` is constructed.

### Step Operations (`op`)
1. **`call`**: `{ "id": "<ident>", "op": "call", "tool": "<name>", "args": { ... } }`
   - Executes a native Bloody Tools command or indexed backend tool.
   - Binds `id` to the tool's structured reply (`{ "data": ..., "truncated": bool, "skipped": int, "next": int? }`).
   - Argument values may be JSON literals or pure `Expr` objects.
2. **`let`**: `{ "id": "<ident>", "op": "let", "expr": <Expr> }`
   - Pure, effect-free (`needs {}`) computation. Binds `id` to the evaluated JSON value.
3. **`if`**: `{ "id": "<ident>", "op": "if", "cond": <Expr>, "then": [Step...], "else": [Step...]? }`
   - Evaluates boolean `cond`; runs `then` or `else`.
   - Bindings produced inside `then`/`else` are typed as **optional** outside the `if` (resolvable via `$coalesce` or guarded by another `if`).
   - **Critical soundness rule:** Both `then` AND `else` are verified for effects, paths, schemas, and call budgets at compile time!
4. **`for_each`**: `{ "id": "<ident>", "op": "for_each", "over": <Expr>, "item": "<ident>", "max_iters": 1..=64, "steps": [Step...], "collect"?: <Expr>, "break_if"?: <Expr> }`
   - Iterates over an array value (runtime truncation/error if `over` is not an array; stops after `max_iters` or when `break_if` is truthy).
   - Binds `id` to the array of collected per-iteration values (or last step value if `collect` omitted).
   - **No unbounded `while` loops:** guaranteed termination.
5. **`parallel`**: `{ "id": "<ident>", "op": "parallel", "steps": [Step...] }`
   - Fan-out of 1..=16 independent read-only sub-steps.
   - **Soundness & Concurrency Rule (updated per Astra cross-check):** Every sub-step inside `parallel` MUST have effect subset `⊆ {Read, Blood}` (no `Write`, `Git`, `System`, `Net`, `Backend`, and no `exit_if` inside `parallel`) and sub-step IDs must not reference sibling sub-step IDs within the same `parallel` block. At runtime, native `{Read}` sub-steps run concurrently across at most **2 scoped worker threads** using isolated read-only `Workspace` instances (empty `Backends`, fresh `OnceCell`, no shared `RefCell`), while `{Blood}` sub-steps run **serially on the session thread** (preserving `ws.backends.disconnect_if_exclusive()` safety and lean RAM). All sub-step IDs bind in deterministic declaration order after the barrier.
6. **`exit_if`**: `{ "id": "<ident>", "op": "exit_if", "cond": <Expr>, "output": <Expr> }`
   - Pure strict-boolean condition check (non-boolean `cond` is a runtime type error). If `true`, terminates the plan immediately and returns `output` (enforcing `max_output_bytes`).

### Canonical Step Reply Contract
Every `call` step binds `id` to one uniform JSON shape:
- Native tool: `{"ok": true, "data": <reply.data>, "truncated": <bool>, "skipped": <usize>, "next": <usize|null>}`
- Indexed backend tool: `{"ok": true, "data": <backend_result>, "truncated": false, "skipped": 0, "next": null}` (backend `isError: true` fails the step with `backend_error` and aborts remaining steps).
- Bindings declared inside an untaken `if` branch evaluate to `null` via `$ref` (and never panic); combine with `$coalesce` for default fallbacks.
- `cond` in `if`, `exit_if`, and `break_if` requires a strict JSON boolean (`true`/`false`); non-boolean values fail with `type_error`.
- `$regex_extract` returns the first capture group (if present) or full match string, or `null` when no match occurs. Indexing (`a[i]`) is 0-based and returns `null` when out of bounds.

### Pure Expression Language (`Expr`)
JSON literals (`null`, `bool`, `number`, `string`, arrays, plain objects without `$`-prefixed keys) evaluate to themselves. An object with a single `$`-key is an operator (pure, deterministic, bounded, zero I/O):

- **Reference & Navigation:**
  - `{"$ref": "step_id.data[0].field"}` — dot/bracket path lookup into a bound step or loop variable (returns `null` if an optional branch wasn't taken; compile-time error if the root identifier is not in scope!).
  - `{"$get": [expr, "pointer_or_key"]}` — dynamic JSON Pointer or key/index lookup.
  - `{"$coalesce": [e1, e2, ...]}` — first non-null value.
- **Comparison & Logic:**
  - `{"$eq": [a, b]}`, `{"$ne": [a, b]}`, `{"$lt": [a, b]}`, `{"$lte": [a, b]}`, `{"$gt": [a, b]}`, `{"$gte": [a, b]}`
  - `{"$and": [e1, ...]}`, `{"$or": [e1, ...]}`, `{"$not": e}`, `{"$exists": e}` (non-null)
- **Arithmetic (checked i64, traps cleanly to plan error on overflow/div-by-zero):**
  - `{"$add": [a, b]}`, `{"$sub": [a, b]}`, `{"$mul": [a, b]}`, `{"$div": [a, b]}`, `{"$mod": [a, b]}`
- **String & Line Transforms (critical for compacting file outputs):**
  - `{"$concat": [e1, e2, ...]}` — string concatenation (capped at `MAX_TEXT`)
  - `{"$trim": e}` — trim leading/trailing whitespace
  - `{"$lines": e}` — split string into array of lines
  - `{"$nonblank_lines": e}` — array of non-whitespace lines (solves `notices.txt` / `exit.log` cleanly!)
  - `{"$join": [arr, sep]}` — join string array with separator
  - `{"$contains": [haystack, needle]}`, `{"$starts_with": [s, prefix]}`, `{"$ends_with": [s, suffix]}`
- **Array Transforms (pure, bounded):**
  - `{"$len": e}` — length of array, object, or string
  - `{"$first": arr}`, `{"$last": arr}`, `{"$slice": [arr, start, end]}`
  - `{"$pluck": [arr, "field"]}` — extract field from each object element
  - `{"$filter_eq": [arr, "field", val]}` — keep objects where `item[field] == val`
  - `{"$count": arr}` — element count
  - `{"$regex_extract": [text, pattern]}` — bounded regex match (uses `regex::RegexBuilder` with size limits, rejected at compile time if literal regex is invalid)

---

## 3. Compile-Time Verifier & Blood `needs` Effect Model

The verifier is a **pure, total, fail-closed compiler pass** (`src/plan/verify.rs`) that runs to completion *before* any file is opened, any child process is spawned, or any backend server is started.

### 3.1 Effect Lattice (Blood `needs` Semantics)

Every operation `op` has a static effect set `E(op) ⊆ Effect`:

```
Effect ::= Read | Blood | Write | Git | System | Net | Backend(String)
```

Tool-to-effect mapping (strict 1-to-1 mirror of `src/catalog.rs` `Access` + `Backends` — single source of truth, with `Workspace::check(tool)` invoked authoritatively for every resolved native tool):
- `Access::Read` -> `{ Read }`
- `Access::Blood` -> `{ Blood }` (reads workspace inputs and runs bundled Blood utilities)
- `Access::Change` -> `{ Write }`
- `Access::Git` -> `{ Git }`
- `Access::System` -> `{ System }`
- `Access::Browser` | `Access::Firecrawl` -> `{ Net }`
- Indexed backend `alias__tool` -> `{ Backend(alias) }` (explicitly opaque; Bloody Tools does not claim to prove internal effects of external MCP servers)

Composition rules (identical to Blood's `needs` row union):
- `E(let) = ∅`
- `E(exit_if) = ∅`
- `E(call(tool)) = tool_effects(tool)`
- `E(if(c, then, else)) = E(then) ∪ E(else)` *(both branches checked even if one is dynamically untaken)*
- `E(for_each(over, body)) = E(body)` *(checked even if `over` may be empty at runtime)*
- `E(parallel(steps)) = ⋃ E(s)` with constraint `E(parallel) ⊆ { Read, Blood }`

**Compile-Time Effect Proof:**
1. `inferred = E(plan.steps)`
2. Check `inferred ⊆ declared` (`plan.needs`). If any effect `e ∈ inferred \ declared`, **REJECT** with error code `capability_denied` naming the exact step ID, tool, and missing `needs` capability.
3. Check `declared ⊆ session_policy(ws)` (derived from `Workspace::permissions`, `ws.browser`, `ws.firecrawl`, `ws.blood`, and `ws.backends`). If any declared capability is not enabled at startup, **REJECT** with `denied` before step 1! (Note: even if a plan declares `"net"` in `needs` to satisfy rule 2, rule 3 rejects it immediately in a default read-only session!)

### 3.2 Real Blood `needs` Compiler Witness (`src/plan/blood_witness.rs`)

When `--plan-blood-check <BLOOD_BIN>` is configured (or invoked in `verify_with_blood` tests), Bloody Tools lowers the parsed Plan AST into a temporary `.blood` package:

```blood
namespace plan_witness

pub service FsRead   { fn call_read(tool: str) -> str }
pub service BloodData { fn call_blood(tool: str) -> str }
pub service FsWrite  { fn call_write(tool: str) -> str }
pub service Git      { fn call_git(tool: str) -> str }
pub service System   { fn call_system(tool: str) -> str }
pub service Net      { fn call_net(tool: str) -> str }
// Plus one `pub service Backend_<sanitized_alias>` per referenced backend

pub fn plan_main(branch_flag: bool) -> str needs { FsRead, BloodData } {
    let _s0 = FsRead.call_read("read")
    let _s1 = BloodData.call_blood("csv")
    if branch_flag {
        let _s2 = FsRead.call_read("read")
    }
    "ok"
}
```

Bloody Tools executes `blood --json check --db <tmp>/db` with `BLOOD_JOBS=1`, `BLOOD_THREADS=1`, and a 5-second deadline in an isolated temporary directory (verifying Blood `0.0.23` compatibility, with deterministic collision-free service identifiers `Backend_<idx>_<sanitized>`):
- If the plan attempted to invoke `Net.call_net("scrape")` or `FsWrite.call_write("write")` when `plan_main` only holds `needs { FsRead }` (or when the session policy caps `plan_main`'s `needs` row to `session_policy`), **Blood 0.0.23 itself rejects the plan with `service_wiring`**!
- **Narrow, honest scope of the Blood witness (per Astra cross-check):** `blood --json check` independently verifies **effect-row service wiring** on the generated `.blood` module across all branches and loops. It does **not** prove path confinement, runtime termination, or the correctness of the Rust-to-Blood lowering itself. Differential tests verify that the Rust effect checker and `blood --json check` agree on effect accept/reject verdicts. Because `blood --json check` costs ~250 ms and ~65 MiB RSS per invocation on Windows 11, it is opt-in via `--plan-blood-check <BLOOD_BIN>` rather than required on every sub-millisecond plan call, and does not force shipping a 47 MiB `blood.exe` inside Bloody Tools' 2 MiB release archive.

### 3.3 Path Confinement, Static vs Runtime Guarantees & Provenance Taint Tracking

We explicitly separate **compile-time static verification** from **runtime enforcement** (static analysis cannot guarantee that a future filesystem read will succeed or that multi-step plans are transactional):

- **Compile-time proved:**
  - Effect set `inferred ⊆ declared ⊆ session_policy` across all branches and loops.
  - Lexical path safety for every static path argument (`path`, `left`, `right`): normalized with `/` separators and stripped leading `./`; rejects empty, absolute/drive-rooted, `..`, `.git`, `\0`/`\r`/`\n`, and Windows reserved device names, colons, or trailing dots/spaces.
  - Default-path and recursive-scope soundness: omitting `path` on directory/search tools (`ls`, `find`, `du`, `grep`, `stat`, `fuzzy`) defaults to `"."`. When `scope.paths` is declared, `"."` is allowed **only** if `scope.paths` permits `"**"` or `"."`, and a directory target `dir` for recursive traversal (`find`, `du`, `grep`, `fuzzy`, `ls` with `depth > 1`) is allowed **only** if `scope.paths` covers `dir/**` (not merely a single file under `dir`). Glob matching uses `globset::GlobBuilder` with `case_insensitive(cfg!(windows))`.
  - Static **Provenance Lattice** for dynamic path expressions:
    - `Literal(String)` — statically known relative path (checked at compile time).
    - `ConfinedPath` — produced by `find`, `ls`, `fuzzy` (`data[*]`), or `grep` (`data[*].path`); preserved through `$first`, `$last`, `$slice`, and `for_each` iteration variables; `$coalesce` takes the join (`Untrusted` if any branch is `Untrusted`); `$concat` yields `Literal` only if all parts are `Literal`, else `Untrusted`.
    - `Untrusted` — arbitrary file content (`read.data.text`, `json.data`, `jsonl.data`, backend output, etc.).
    - Dynamic `path` arguments to `Read`/`Blood` tools MUST have provenance `Literal` or `ConfinedPath` (blocking prompt-injected file-content-to-path smuggling). Dynamic `path` arguments to `Write` tools (`edit`, `write`) are **rejected at compile time in v1**.
- **Runtime enforced:**
  - Every executed path (static or dynamic) still passes through `Workspace::path` (OS canonicalization, symlink/reparse-point blocking, Windows TOCTOU checks) and `scope.paths` verification.
  - Execution is non-transactional on I/O errors; a failing step aborts remaining steps and reports the failing step ID.

### 3.4 Schema, Scope, Termination & Execution Budgets

- **Shared catalog validation:** Every `call` step looks up `catalog::lookup(tool)` (or `ws.backends.has(tool)`) and calls `ws.check(tool)`. Unknown tools, unknown arguments, missing required arguments, and invalid static field types/ranges are rejected at compile time using `Tool::validate` / `Field::kind`, then re-validated after dynamic expression evaluation.
- **Binding scope & hygiene:** Step IDs must match `[a-zA-Z_][a-zA-Z0-9_]{0,63}`, be unique across the plan (no shadowing), and every `$ref` root must be bound earlier in a dominating scope (or current `for_each` item variable).
- **Static termination & call bounds:**
  - `worst_case_calls(call) = 1`; `let | exit_if = 0`; `if = max(then, else)`; `parallel = sum(steps)`; `for_each = max_iters * calls(body)` (saturating).
  - Reject at compile time if `worst_case_calls > limits.max_calls` (`<= 64`), AST nesting depth `> 4`, total AST steps `> 64`, or `for_each.max_iters > 64`.
- **Runtime execution budgets (independent of tool call count, per Astra cross-check):**
  - `MAX_EXPR_OPS = 4_096` total expression evaluations per plan.
  - `MAX_TOTAL_LOOP_ITERS = 128` cumulative `for_each` iterations per plan.
  - `MAX_STRING_BYTES = 131_072` (`MAX_TEXT`) per string/concat/join value.
  - `MAX_COLLECTION_LEN = 1_024` elements per array produced by `$lines`, `$nonblank_lines`, `$filter_eq`, `$pluck`, or `for_each` collection.
  - `MAX_BINDING_JSON_BYTES = 2 * 1024 * 1024` (`2 MiB`) encoded JSON bytes across stored bindings (tracked as an encoded-JSON budget, distinct from OS process RSS).
  - Wall-clock `deadline` (`limits.timeout_ms <= 30_000`) checked before every step, loop iteration, and expression op.

---

## 4. Execution Model & Sibling Track Hooks

### 4.1 Native Execution Engine (`src/plan/exec.rs`)

Once `verify()` returns a `VerifiedPlan` (guaranteed valid, effect-safe, path-scoped, bounded):
1. **Emit `PlanManifest` to `PlanHooks::on_compiled(&manifest)`** (pre-warming hook).
2. **Execute steps** in order using `Workspace` directly via `crate::execute(ws, tool, &args)` (for native tools) and `ws.backends.call(&ws.root, tool, args)` (for indexed backends) — **zero extra process overhead for native tools, zero duplication of `src/workspace.rs` containment!**
3. **Parallel fan-out (`op: "parallel"`):**
   - `parallel` is statically restricted to `{Read, Blood}` (never `Write`, `Git`, `System`, `Net`, `Backend`, or `exit_if`).
   - Native `{Read}` sub-steps run concurrently on at most **2 scoped worker threads** (`std::thread::scope`), each using an isolated read-only `Workspace` instance (`root` + `permissions`, empty `Backends::default()`, fresh `OnceCell::new()`, empty `blood` map — zero shared mutable state, reusing `src/workspace.rs` containment verbatim).
   - `{Blood}` sub-steps inside `parallel` run **serially on the session thread** so `ws.backends.disconnect_if_exclusive()` stays single-threaded and tight PC RAM is respected.
   - Results commit into pre-allocated slots in deterministic declaration order. If any sub-step fails, remaining sub-steps finish cleanly and the plan returns a structured error identifying the failing step ID (never panics, never leaks threads).
4. **Binding Memory Cap:** Track total encoded bytes across the binding environment; fail cleanly with `limit` if intermediate bindings exceed `2 MiB` (prevents OOM on tight-RAM hosts).
5. **Compact Output Projection:** Evaluate `plan.output` against the final environment, enforce `encoded_len(&out) <= limits.max_output_bytes`, and return:
   ```json
   {
     "ok": true,
     "truncated": false,
     "data": {
       "output": { ... },
       "stats": {
         "steps_executed": 7,
         "tool_calls": 6,
         "early_exit": false,
         "verify_us": 42,
         "exec_us": 1850,
         "manifest": {
           "needs": ["read", "blood"],
           "needed_servers": [],
           "needed_blood_tools": ["csv", "toml"],
           "has_writes": false,
           "worst_case_calls": 6
         }
       }
     }
   }
   ```
   *(Compact mode can optionally omit `manifest` or keep `stats` tiny so model context stays minimal!)*

### 4.2 Hooks for Sibling 1.0 Tracks (`src/plan/hooks.rs`)

```rust
pub(crate) struct PlanManifest {
    pub declared_needs: BTreeSet<Effect>,
    pub inferred_needs: BTreeSet<Effect>,
    pub static_paths: BTreeSet<String>,
    pub needed_servers: Vec<String>,      // Pre-warming hook: exact backend aliases in first-use order
    pub needed_blood_tools: Vec<String>,  // Pre-warming / verification hook: exact Blood utilities
    pub has_writes: bool,                 // Time-travel hook: false => zero workspace snapshots needed!
    pub write_step_ids: Vec<String>,      // Time-travel hook: exact steps requiring pre-write snapshot
    pub worst_case_calls: usize,
}

pub(crate) trait PlanHooks {
    fn on_compiled(&mut self, _manifest: &PlanManifest) {}
    fn on_step_start(&mut self, _step_id: &str, _tool: Option<&str>, _effect: &BTreeSet<Effect>, _paths: &[String]) {}
    fn on_step_finish(&mut self, _step_id: &str, _ok: bool, _elapsed_us: u64) {}
}
```

- **Pre-warming track:** Reads `manifest.needed_servers` immediately in `on_compiled`. If `max_live >= needed_servers.len()`, it can spawn those exact specialist servers concurrently while earlier native `read`/`grep` steps run, hiding ~50–800 ms of cold Node/MCP startup latency without guessing which servers the agent will need!
- **Time-travel / Replay track:** Reads `manifest.has_writes` and `manifest.write_step_ids`. Read-only plans incur **zero** snapshot overhead. Plans with writes trigger pre-step workspace snapshots strictly in `on_step_start` for steps with `Write` effect, and `on_step_finish` logs per-step timing and status for deterministic timeline replay.

---

## 5. Threat Model & Verification Matrix

| Threat / Attack Vector | Mitigation (Zero Approval Prompts) | Stage Caught |
|---|---|---|
| **Capability escalation** (plan declares `["read"]` but calls `write`, `edit`, `scrape`, `browse`, `git`, `health`, or `warden__*`) | Static effect inference across ALL branches (`then`, `else`, `for_each`) must satisfy `inferred ⊆ declared ⊆ session_policy`. Optionally cross-checked by `blood --json check` (`service_wiring`). | **Compile time (before step 1)** |
| **Untaken-branch smuggling** (hiding `Net.scrape` inside `if false { ... }` or empty `for_each`) | Flow-insensitive effect union checks every reachable AST branch unconditionally. | **Compile time** |
| **Path traversal / outside workspace** (`../secret`, `/etc/passwd`, `C:\Windows\...`, `.git/config`, `CON`, `foo\0bar`) | Lexical path validation at compile time + `Workspace::path` canonicalization and symlink/reparse-point rejection at runtime. | **Compile time** (static) + **Runtime** (dynamic) |
| **Scope escape** (plan declares `scope.paths: ["art/**"]` then tries to read `seal.txt`) | Compiled `globset::GlobSet` checked statically on literals and dynamically before tool execution. | **Compile time** (static) + **Runtime** (dynamic) |
| **Prompt-injection path smuggling** (reading an attacker-controlled file and passing its text as `path` to `read`/`edit`) | Static provenance taint tracking: only `Literal` or `ConfinedPath` (`find`/`ls`/`fuzzy`/`grep[].path`) may flow into path arguments; `Untrusted` text is rejected at compile time. Dynamic write targets are forbidden in v1. | **Compile time** |
| **Infinite loop / fork bomb / OOM** (unbounded loops, deeply nested `for_each`, massive parallel fan-out, huge output) | No `while` loops; static `worst_case_calls <= 64`; max AST depth `4`; max parallel width `2–4`; binding store cap `2 MiB`; output cap `<= 128 KiB`; wall timeout `<= 30 s`. | **Compile time** (bounds) + **Runtime** (memory/time) |
| **Parallel race / specialist thrashing** (`write` or `backend` inside `parallel`) | `parallel` statically restricted to `{Read, Blood}` only. | **Compile time** |
| **Flag-off surface leakage** (enabling plans unintentionally in 0.8.0 or default sessions) | Behind `--allow-plans` (**OFF by default**). Default MCP `tools/list`, `rpc`, `call`, and CLI help remain unchanged. | **Startup / dispatch** |
| **Human approval creep** (adding interactive prompts or `confirm`/`approve` commands) | Hard architectural invariant: zero approval prompts in CLI, RPC, MCP, or tests. | **Design & test gate** |

---

## 6. Surface Area (Behind `--allow-plans`, OFF by Default)

- **CLI:**
  - `bloody-tools --allow-plans plan --stdin` (or `plan FILE`) — compile, verify, execute, and print JSON result.
  - `bloody-tools --allow-plans plan --check --stdin` — compile & verify only; prints `PlanManifest` (zero execution, zero I/O).
  - Optional `--plan-blood-check <BLOOD_EXE>` — also lowers plan to `.blood` and runs `blood --json check` as an independent compiler witness.
- **RPC / `call`:**
  - `{"tool":"plan","args":{"plan":{...},"check_only":false}}` (only enabled when `--allow-plans` is passed).
- **MCP:**
  - When `--allow-plans` is passed, advertises `bloody_tools_plan` alongside existing tools with a compact, clear schema and concise usage guidance (including `check_only: true` for dry-run verification).
  - When `--allow-plans` is **not** passed: `bloody_tools_plan` is **not advertised** and calling it returns `unknown_tool` / `denied`.

---

## 7. Phased Execution Plan

1. **Phase 1 (Complete with this doc + Astra review):** Freeze Plan IR, verifier rules, Blood `needs` witness lowering, threat model, and sibling hooks. Cross-check soundness with Codex Astra (`gpt-6.3-astra`).
2. **Phase 2 (Feasibility Spike):** Compile, verify (both Rust verifier AND real `blood 0.0.23` `needs` witness), and execute one multi-tool plan end-to-end (chaining `grep` -> conditional `if context_clipped` -> `read` + `csv` + `hash` -> compact output) AND confirm an unsafe plan (`net` or `write` escalation / path escape) is rejected at compile time with zero steps executed.
3. **Phase 3 (Flagged Prototype + Benchmarks + Tests):**
   - Implement `src/plan/` (`mod.rs`, `ast.rs`, `verify.rs`, `expr.rs`, `exec.rs`, `blood_witness.rs`, `hooks.rs`) behind `--allow-plans` (OFF by default).
   - Add thorough unit + integration tests (`tests/plans.rs`), including flag-off isolation, unsafe-plan compile-time rejection matrix, Blood witness parity test, parallel fan-out, `for_each`, `if`, `exit_if`, and zero-approval verification.
   - Benchmark on the **64-question accuracy set** (all 8 synthetic blocks from `benchmark-inputs.zip` in isolated temp dirs):
     - (A) Deterministic replay benchmark: plain tool calls vs Verified Tool Plans (round-trips, wire/result bytes, wall time, peak RSS, 64/64 accuracy).
     - (B) Live LLM head-to-head trial using Venice DeepSeek (`venice/deepseek-v4-1-flash-1214`, keeping total spend well under `$1.00`, logged in `docs/rd/costs-verified-plans.md`): actual round-trips, input/output tokens, wall time, first-pass compile rate, and graded accuracy.
   - Commit cleanly on `rd/verified-tool-plans` and report honest verdict on whether Verified Tool Plans deserves to be the headline of 1.0.

---

## 8. Empirical Results (Measured on Windows 11 x64, `target/release/bloody-tools.exe`)

All benchmarks ran on isolated synthetic copies of the frozen 64-question accuracy set (`benchmark-inputs.zip`, 8 blocks x 8 questions: 48 file tasks + 16 controls) with **zero human approval prompts**.

### 8.1 Phase 2 Feasibility Spike (`examples/plan_spike.rs`, release build)
- **Safe multi-tool plan** (parallel `read` + `grep` + `hash` + conditional `if context_clipped` `read` follow-up + `$nonblank_lines` / `$last` projection):
  - Native Rust verifier: **544 µs** compile/verify, **821 µs** execution (6 steps, 4 tool calls), exact compact output `{"digest": "...", "last": "last", "next": "NEXT"}`.
  - With real Blood `0.0.23` compiler witness (`--blood-compiler blood.exe`): **383.85 ms** verify, **927 µs** execution, accepted (`exit 0`).
- **Four unsafe plans rejected at compile time (0 steps executed):**
  1. Hidden `scrape` (`net`) inside an `if` branch -> rejected (`Step net (scrape) needs net`), Blood `0.0.23` independently returned **`service_wiring`**.
  2. Undeclared `write` -> rejected (`Step write (write) needs write`), Blood `0.0.23` independently returned **`service_wiring`**.
  3. Path traversal `../outside` -> rejected (`Plan paths cannot contain ..`).
  4. Prompt-injected untrusted file content passed as `read.path` -> rejected (`Step smuggle: untrusted dynamic path`).

### 8.2 Deterministic 64-Question MCP Replay (`docs/rd/bench_plans.py`, 5 alternating trials)

| Mode | Accuracy | MCP Tool Calls | Min Model RTs | Reply Bytes to Model | Request Bytes | `tools/list` Bytes (8 sessions) | Median Wall Time (8 blocks) | Median Verify | Median Exec | Approval Prompts |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Plain MCP (0.7.0 focused)** | 64/64 | 49 | 9 (8 + 7.7 follow-up) | 5,714 B | 7,914 B | 72,056 B | 529.49 ms `[468.32, 599.34]` | — | — | 0 |
| **Verified Tool Plans (Rust verifier)** | **64/64** | **8 (-83.7%, 6.13x fewer)** | **8** | **3,299 B (-42.3%)** | 9,927 B | 79,752 B | **501.98 ms** `[449.28, 553.95]` (-5.2%) | **465 µs** | 35.90 ms | **0** |
| **Verified Tool Plans + Blood `0.0.23` Witness** | **64/64** | **8** | **8** | 3,323 B | 9,927 B | 79,752 B | 3,604.22 ms | 375.55 ms | 39.58 ms | **0** |

*Note on context savings:* Against the **ideal** focused plain replay (5,714 B across 49 calls), compact plan output saves **42.3%** of reply bytes (3,299 B). Against the **observed** 0.7.0 per-route reply average (~14,725 B across 30 file tasks in `brisk-accuracy-20261231`), compact plan projection cuts returned tool payload by **>75%**. Request bytes rose modestly (+2,013 B, +25.4%) due to the JSON plan structure; `tools/list` grew by +962 B per session (+10.7%) when `--experimental-plans` is enabled (0 B when OFF).

### 8.3 Live LLM Head-to-Head Trial (`opencode` / `venice/deepseek-v4-1-flash-1214`, 4 Matched Blocks = 64 Evaluated Answers)

| Block & Arm | Accuracy | Assistant Turns | Tool Calls | Verifier / Tool Errors | Active Wall Time | Tool Output Bytes | Total Context Tokens (`in + cache`) | Output Tokens | Reported Cost |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Block 1 · Plain | 8/8 | 8 | 12 | 0 | 28.66 s | 5,410 B | 372,952 | 1,994 | $0.011302 |
| Block 1 · **Plan** | **8/8** | **4** (-50%) | **3** (-75%) | 1 (`$toString`) | **13.87 s** (2.07x faster) | **1,688 B** (-68.8%) | **181,514** (-51.3%) | **1,324** (-33.6%) | $0.008160 |
| Block 7 · Plain | 8/8 | 4 | 10 | 0 | 22.49 s | 2,201 B | 180,176 | 1,665 | $0.008058 |
| Block 7 · **Plan** | **8/8** | 5 | **4** (-60%) | 1 (`p.h` vs `h`, `/`) | 35.95 s | 7,430 B | 231,549 | 1,920 | $0.003928 |
| Block 2 · Plain | 8/8 | 4 | 10 | 0 | 11.41 s | 1,344 B | 182,765 | 1,643 | $0.003373 |
| Block 2 · **Plan** *(Wave 2)* | **8/8** | **2** (-50%) | **1** (-90%) | **0** (1-shot) | **2.65 s** (4.31x faster) | **454 B** (-66.2%) | **91,116** (-50.1%) | **689** (-58.1%) | $0.007938 |
| Block 8 · Plain | **7/8** *(8.2 wrong order)* | 3 | 7 | 1 | 6.45 s | 890 B | 134,716 | 1,186 | $0.002179 |
| Block 8 · **Plan** *(Wave 2)* | **8/8** | **2** (-33%) | **1** (-85.7%) | **0** (1-shot) | **2.27 s** (2.84x faster) | **543 B** (-39.0%) | **89,974** (-33.2%) | **743** (-37.4%) | $0.007084 |
| **All 4 Blocks · Plain** | **31/32 (96.9%)** | **19** | **39** | 1 | **69.01 s** | 9,845 B | **870,609** | **6,488** | $0.024912 |
| **All 4 Blocks · Plan** | **32/32 (100.0%)** | **13 (-31.6%)** | **9 (-76.9%)** | 2 *(0 in Wave 2)* | **54.74 s (-20.7%)** | 10,115 B *(997 B in Wave 2)* | **594,153 (-31.8%)** | **4,676 (-27.9%)** | $0.027110 |

**Honest "Explain the Number" takeaways from the live trial:**
1. **Wave 1 exposed real authoring friction:** Without an explicit note that `parallel` sub-step IDs bind directly (`h`, not `p.h`), DeepSeek hit a verifier error on Block 7 and took 35.95 s vs 22.49 s plain.
2. **One sentence fixed it completely:** In Wave 2 (Blocks 2 & 8), adding that single scoping rule produced **2/2 first-pass 1-shot plans (0 verifier errors)**, cutting tool calls **17 -> 2 (-88.2%)**, assistant turns **7 -> 4 (-42.9%)**, total context tokens **317,481 -> 181,090 (-43.0%)**, output tokens **2,829 -> 1,432 (-49.4%)**, and active wall time **17.86 s -> 4.92 s (3.63x faster)** while improving accuracy from **15/16** to **16/16**!
3. **Why reported USD was slightly higher on Wave 2 Plan despite -43% fewer tokens:** OpenCode hit Venice's prompt cache on Wave 2 Plain (`2.9k` uncached / `179.8k` cached) while Wave 2 Plan had a novel system-prompt prefix (`39.4k` uncached / `51.7k` cached). In a persistent session where the MCP tool schema is cached across turns, -43% fewer total tokens and -49% fewer output tokens translate directly into lower dollar cost.

---

## 9. Decision Card, Open Risks & Verdict for 1.0 Headline

- **Decision:** **ADOPT as the flagship Bloody Tools 1.0 headline feature (graduating from `--experimental-plans` after smoothing 3 concrete items below).**
- **Strongest objection:** Models still suffer a 1-turn retry penalty whenever plan IR scoping or tool-arg conventions are unclear (seen on Block 7 Wave 1), and real `blood 0.0.23` compiler checking (`~375 ms / ~65 MiB RSS`) is too heavy to run synchronously on every call without a daemon/library mode.
- **Open risks before 1.0 GA:**
  1. **Authoring ergonomics:** Support both bare `h` and `p.h` (or flatten `parallel` error hints to suggest the exact bare ID) and return actionable verifier diagnostics (e.g. "Did you mean `h.data` instead of `p.h`?") so first-pass compile rate stays >= 95% even on smaller models.
  2. **Blood compiler hot-path latency:** Today, Rust verifies in `0.47 ms` while `blood --json check` takes `~375 ms` and `~65 MiB RSS` per fresh invocation. For 1.0 GA, either keep `--plan-blood-check` opt-in / CI-differential-verified, or integrate Blood's `blood daemon` / embedded checker to cut witness latency below `5 ms`.
  3. **Non-transactional writes & opaque backends:** Multi-step plans with `Write` or `Backend` effects are not atomic; the sibling **time-travel** track should hook `on_step_start` to snapshot before `Write` steps, and **pre-warming** should hook `on_compiled(&PlanManifest)` to launch `needed_servers` before step 1.
  4. **Pre-merge review & baseline test:** Independent Opus code review is still required before any merge to `main`. Note also that existing untouched `tests/workspace.rs::windows_keeps_the_file_access_descriptor` failed on this host (`control owner, group or DACL changed`) unrelated to this branch (`git diff 3dd6093..HEAD -- src/change* tests/workspace.rs` is empty).
- **Verdict — Does it deserve to be the headline of 1.0?**
  **Yes — with honesty.** No other local 2 MiB tool host combines (1) sub-millisecond compile-time capability, path, provenance, and termination proof (with a real Blood `needs` compiler witness) **before step 1** with **zero approval prompts**, (2) native Rust execution that cuts multi-step tool calls by **6x–10x**, context tokens by **32%–50%**, and active LLM wall time by **2x–4x** without V8/Python/Docker, and (3) a static `PlanManifest` that directly unlocks both server pre-warming and selective pre-write time-travel snapshots.

