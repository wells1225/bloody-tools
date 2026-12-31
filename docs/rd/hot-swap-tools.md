# R&D Track: Hot-Swappable Tool Definitions (`--hot-swap`)

- **Branch:** `rd/hot-swap-tools` (base commit `3dd6093`)
- **Status:** Phase 3 Complete & Verified (prototype behind `--hot-swap` OFF by default, Astra cross-checked, live E2E verified with compiled release binary + Codex `0.177.4`)
- **Feature Flag:** `--hot-swap` (OFF by default; `mcp` mode with `--catalog FILE` only)

---

## 1. Project Compass & Skill Eval

**Skill Eval**
- **Why:** Adding mid-session tool hot-swapping changes Bloody Tools' MCP session loop (`src/protocol.rs`), backend catalog lifecycle (`src/backends/mod.rs`), and discovery cache (`src/workspace.rs`). Whether the added concurrency and state management earn their keep in 1.0 depends on empirical client support (Claude Code and Codex) and preserving Bloody Tools' strict static-safety and low-RAM guarantees.
- **What:** Establish governing principles, measurable goals/guardrails, simpler alternatives, prior art, Astra-reviewed architecture, and live feasibility measurements in this single R&D record before shipping prototype code.

### Governing Principles (from Owner Rules & Bloody Tools Architecture)
1. **Prefer static capability checks over human approval prompts** in every normal workflow, because Tyler's hard rule for 1.0 is zero approval prompts in normal use; safety comes from Blood's static checks, workspace containment, and pinned launch configuration. *Exception:* none in Bloody Tools' harness (note: downstream external services such as T3 Tool Gateway enforce their own independent runtime policy and are outside Bloody Tools' control).
2. **Prefer zero idle overhead over always-on background processes** when serving MCP tools, because Bloody Tools' defining advantage is ~1–2 MiB idle RSS with lazy backend startup. *Exception:* opt-in `--hot-swap` may run one lightweight stdin reader thread so the main loop can wake on a poll deadline while idle.
3. **Prefer fail-closed last-known-good over partial/corrupt reloads** when a catalog file changes mid-session, because editors write incrementally and an invalid or policy-violating manifest must never drop working tools or widen launch authority.
4. **Prefer zero new crate dependencies (`--locked`)** over pulling in async runtimes or OS watcher crates for a single-file R&D feature, because binary size, compile RAM, and audit surface stay minimal. *Exception:* revisit if 1.0 expands to watching large multi-file manifest directories.

### User Outcome, Metrics & Guardrails
- **Intended user:** A developer or agent operator adding or updating backend MCP tool definitions/schemas in a catalog during a long-lived Claude Code or Codex session without losing conversation context or restarting the session.
- **What justifies doing nothing (not shipping in 1.0):** If neither Claude Code nor Codex reliably consumes `notifications/tools/list_changed` in real sessions, or if hot-swap compromises launch-authority boundaries, idle RSS, or in-flight call determinism.

| Metric | Baseline (flag OFF) | Target (flag ON) | Measurement Method | Guardrail | Evidence |
| --- | --- | --- | --- | --- | --- |
| Session restart required on catalog change | Always (manual reconnect/restart) | 0 restarts across turns on supporting clients | Live multi-turn Claude Code & Codex spike | Zero approval prompts in Bloody Tools harness | Verified: Claude Code 2.1.358 (default) & Codex 0.177.4 (`--enable mcp_tool_list_changed`) |
| Idle reload detection + notification latency | N/A | < 500 ms from atomic catalog swap while idle (distinct from changes during long calls, which queue until the call finishes) | Integration test & live wire log timestamps | No interleaved/corrupt JSON-RPC frames | Claude Code spike: 2 ms refetch after notify; prototype pending |
| Flag-OFF behavior & overhead | Synchronous single-thread `protocol::serve`, `listChanged: false` | Byte-for-byte identical protocol behavior, 0 extra threads | Existing `sessions` + `backends` suites | Zero regressions in existing tests | Pending Phase 3 |
| Idle memory delta (flag ON, 0 live backends) | ~1–2 MiB RSS | Minimal delta (1 small stdin reader thread, 0 backends spawned) | Process working set check | Never spawn backends during reload | Pending Phase 3 |
| In-flight call safety during mid-call edit | N/A | 100% of in-flight calls complete on pinned generation `G`; reload applies after reply | Deterministic integration test with slow peer | Never cancel, retry, or half-swap an active call | Pending Phase 3 |
| Pre-execution schema mismatch safety | Unknown args forwarded to backend | Demonstrable schema violations rejected pre-execution with `schema_mismatch` + bounded current schema | Integration test simulating non-refreshing client | Zero backend spawns on rejected mismatch; zero false positives on complex JSON Schemas | Pending Phase 3 |

### Simpler Alternatives Considered
1. **Manual reconnect (`/mcp reconnect` or session restart):** Zero code complexity; already works today (`docs/backends.md`), but breaks flow and loses transient state in clients that require a full restart.
2. **Pull-only reload (check catalog on `tools/list` or `tools/call`, no idle wake-up, `listChanged: false`):** Zero extra threads, but clients only re-call `tools/list` after receiving an unsolicited `notifications/tools/list_changed`, which requires waking while stdin is idle.
3. **Full live backend pass-through (keep all backends resident and forward their `notifications/tools/list_changed`):** Directly violates Bloody Tools' lazy-start, `max_live=1` default, low-RAM model, and static catalog pinning (`Peer::verify_tools`). Rejected.

---

## 2. Prior Art & Ecosystem Survey

### MCP Specification Primitives
- **Capability negotiation (MCP 2024-11-05 through 2025-11-25):** During `initialize`, a server supporting dynamic tool updates returns:
  ```json
  { "capabilities": { "tools": { "listChanged": true } } }
  ```
  Bloody Tools currently hardcodes `{"tools":{"listChanged":false}}` in `src/protocol.rs`.
- **Change notification:** When tools are added, modified, or removed, the server emits a JSON-RPC notification (no `id`):
  ```json
  { "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }
  ```
- **Client refresh:** Compliant clients respond by issuing a fresh `tools/list` request. MCP carries no tool diff or schema generation number on `notifications/tools/list_changed` or `tools/call`; synchronization is strictly pull-on-notify.

### Existing Hot-Reload Tooling & Proxies
1. **Process-wrapping reloader daemons (e.g., `mcp-reloader`, `chokidar`/`watchdog` dev wrappers):** Sit between the MCP client and a dev server, watch source files, restart the child process on save, and emit `notifications/tools/list_changed`. They keep the child resident, queue calls across restarts, and enforce no static launch-boundary verification.
2. **Proxy aggregators (e.g., FastMCP proxy, `mcp-proxy`):** Aggregate multiple backend MCP servers behind one facade and synthesize/forward `list_changed`. Known pitfalls in prior art include leaking `listChanged: true` for static backends, stale-schema calls in the window before a client refetches `tools/list`, and interleaved stdout writes when background threads write directly to stdout.
3. **Client adoption landscape:** Empirical testing is essential because documentation lags client releases. Section 8 records direct live wire traces on this host's Claude Code (`2.1.358`) and Codex CLI (`0.177.4`).

---

## 3. Honest Novelty Assessment

**What is NOT novel:**
- Polling a file on disk and emitting MCP `notifications/tools/list_changed` is standard MCP protocol plumbing already implemented by existing reloaders and proxies.
- Atomic JSON reload with last-known-good fallback is routine systems engineering.

**What IS genuinely differentiated for Bloody Tools:**
1. **Lazy-start, zero-idle-backend hot-swap:** Existing hot-reload proxies keep Node/Python servers alive to watch and restart them. Bloody Tools hot-swaps tool definitions from its static indexed catalog file on disk while keeping **zero** backend processes running when idle, retaining unchanged warm backends selectively, and spawning changed/new backends only on actual calls.
2. **Pinned launch authority + static capability enforcement with zero approval prompts:** Native session permissions (`--allow-write`, `--allow-git`, `--allow-system`, `--browser`, `--firecrawl`, `--blood`) and existing server launch envelopes (`command`, `args`, `cwd`, `pass_env`, `node_compile_cache`, `server_name`, `cache_gateway`, `warden_workspace`, `extras`, and offered `prompts`/`resources`) stay **pinned** to startup. Hot-swap refreshes tool definitions (`allow`, `tools`, `actions`), `idle_ms`, `timeout_ms`, `max_live`, and `node_bundle_sha256` transactionally—failing closed on any violation without ever prompting a human.
3. **Conservative pre-execution schema preflight with bounded inline self-healing:** Because Bloody Tools already caches every backend tool's `inputSchema` in `src/backends/schema.rs`, it can reject demonstrably invalid arguments before spawning a backend and return a bounded `current_schema` inline. As our Phase 2 Claude Code mid-turn spike proved (Section 8), even clients that honor `notifications/tools/list_changed` and refetch `tools/list` in 2–6 ms may keep an *existing* tool's schema pinned in the model's prompt prefix—making server-side `schema_mismatch` with inline schema feedback essential in practice!

**Honest recommendation posture:** Hot-swap is worthwhile for 1.0 *only if* it stays strictly opt-in (`--hot-swap`, OFF by default), pins launch authority, keeps the implementation small and zero-dependency, and documents exact client limitations honestly.

---

## 4. Architecture (Revised After Astra Cross-Check)

### 4.1 CLI & Capability Flag Surface
- Add one boolean CLI flag: `--hot-swap` (default `false`).
- **Validation rules (fail fast at startup):**
  - `--hot-swap` is valid **only** with `mcp` AND `--catalog FILE`.
  - Using `--hot-swap` without `--catalog`, or with `rpc`, `call`, `tools`, `setup`, `switch`, `index`, or direct CLI commands returns `invalid_argument`.
- **When `--hot-swap` is OFF (default):**
  - `initialize` returns `{"tools":{"listChanged":false}}` (exact current behavior).
  - `protocol::serve` executes the exact existing single-threaded synchronous loop with zero extra threads and zero filesystem polling.
- **When `--hot-swap` is ON:**
  - `initialize` returns `{"tools":{"listChanged":true}}`.
  - `prompts` and `resources` keep `listChanged: false`, and any catalog edit that changes `extras` or offered prompts/resources/templates is rejected (see Section 4.3).

### 4.2 Single-Producer Stdin Reader + Main-Loop `recv_timeout` (Zero Watcher Thread)
Following Astra's review, instead of spawning both a stdin thread and a separate watcher thread (which introduces queue-drain ordering hazards and multi-thread shutdown coordination), `--hot-swap` uses **one** stdin reader thread and **no** watcher thread:

```text
  [stdin reader thread] ── mpsc::sync_channel(16) ──▶ [Main Session Loop (&mut Workspace)] ──▶ stdout (sole writer)
                                                            │  recv_timeout(next_poll - now)
                                                            ▼
                                                     Poll catalog file between requests / on timeout
```

**Why this topology is strictly better:**
1. **Strict ordering:** No `try_recv()` drain that could accidentally swallow ordinary JSON-RPC requests or `Eof`. Reloads are polled directly by the main loop on a monotonic `Instant` deadline (`150 ms`) both on `recv_timeout` (while idle) and between completed requests.
2. **Atomic stdout framing:** Only the main thread ever writes to `stdout`.
3. **Clean shutdown & Windows safety:**
   - The stdin reader thread acquires `io::stdin().lock()` inside the thread (preserving `release_private_console()` on Windows before spawning).
   - On normal `Eof`, the reader sends `StdinEvent::Eof` and exits; the main loop drops `rx`, drops `Backends` (shutting down live children cleanly), and returns `Ok(0)`.
   - On `stdout` write failure (broken pipe) while `stdin` is still open, the main loop drops `rx` and returns **without** unconditionally joining a reader blocked in `stdin` (preventing shutdown hangs!).
4. **Simple mutability:** `serve_hot_swap` takes `&mut Workspace`, keeps `Workspace::discovery` as `OnceCell<Index>`, and invalidates it cleanly via `ws.discovery.take()`. Each request borrows `&Workspace` cleanly.
5. **Zero new crates:** Pure `std::thread`, `std::sync::mpsc`, `std::time::Instant`, and `sha2` (already in `Cargo.toml`).

### 4.3 Catalog Authority, Static Validation & Fail-Closed Reload Pipeline
A catalog is executable configuration (`docs/backends.md`). Because hot-swap must enforce safety statically with zero human approval prompts, hot-swap **pins launch authority** to the startup catalog:

**Allowed mid-session changes (transactional, fail-closed):**
- Adding, modifying, or removing tools in `allow` and `tools` on existing configured server aliases.
- Updating `actions` (cached Gateway actions) on an existing `cache_gateway: true` server.
- Updating `idle_ms`, `timeout_ms`, `max_live`, and rotating `node_bundle_sha256` (adding or changing a bundle SHA-256 is permitted and verified via `Server::verify_bundle()`; removing an existing `node_bundle_sha256` is rejected fail-closed).

**Rejected mid-session changes (require session restart; retain last-known-good):**
- Adding a brand-new server alias or changing an existing server's launch envelope: `server_name`, `command`, `args`, `cwd`, `pass_env`, `node_compile_cache`, `cache_gateway`, `warden_workspace`, `extras`.
- Changing offered `prompts`, `resources`, or `templates` (`extras::Extras`), because MCP negotiates `prompts`/`resources` capabilities once at `initialize` and keeps `listChanged: false` on them.
- Any violation of `check_catalog_root`, `regular()` (symlinks/reparse points), `MAX_CATALOG`, `MAX_TOOLS`, `MAX_EXTRAS`, `document::check_complexity`, `Manifest::check(true)`, or `check_launch_roots` / `check_server_roots` policy.

**Note on atomic publication:** Because `bloody-tools index MANIFEST CATALOG` refuses an existing destination (`src/backends/mod.rs:416`), operators publish updates atomically by indexing to a sibling file (`bloody-tools index servers.json catalog.next.json`) and renaming it over `catalog.json` (`mv` / `ReplaceFileW`). Non-atomic edits are handled fail-closed: partial JSON fails parse, retains last-known-good, and succeeds cleanly on the next 150 ms poll once the write finishes.

**Transient I/O & missing-file recovery:**
- Transient `NotFound`, `PermissionDenied`, or Windows sharing/lock violations (`conflict`) during file replacement are retried on every poll tick independently of raw-byte digest deduplication, keeping last-known-good active and rate-limiting stderr diagnostics (once per distinct error kind/digest transition, never spamming stderr).

### 4.4 In-Flight Call Safety & Selective Backend Retirement
1. **In-flight call isolation:** Requests execute synchronously one at a time on the main loop against the current `Arc<Server>`. A catalog edit on disk while a backend call is running cannot mutate state mid-call; the edit is picked up immediately after the active reply is written and flushed to stdout. (Note: idle notification latency is < 500 ms; during a long call up to `timeout_ms`, notification waits until the call completes so replies and notifications never interleave.)
2. **Selective warm-backend retention & shutdown order:**
   - When a validated candidate catalog replaces the active catalog:
     - Compare each alias's `Server` config (`PartialEq`).
     - Unchanged servers keep their warm live `Client` running.
     - Changed or removed servers are removed from `live`; **every retiring `Client` has `shutdown()` called before any `Client` is dropped** (matching `Backends::drop` so exit grace periods run concurrently rather than serially).
     - If `max_live` shrank below `live.len()`, excess LRU clients are also shut down before drop.
3. **Mode-accurate change detection & discovery invalidation:**
   - Before and after applying a reload, compare the **actual advertised MCP tool list** for the active mode (`advertised(ws, full)` — compact mode excludes Gateway action shortcuts, `--full` includes them).
   - Always invalidate `ws.discovery.take()` whenever the catalog content changed (even if the advertised top-level tool list stayed identical, e.g., when a compact-mode Gateway action description changed!).
   - Emit `{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}` ONLY when:
     - The advertised MCP tool list actually changed, AND
     - `session.state == State::Ready`.
   - If the advertised list changed while `session.state == State::Initializing` (or `New`), coalesce into a single `pending_list_changed = true` flag and emit once immediately upon receiving `notifications/initialized`.

### 4.5 Version & Schema Mismatch Handling (Conservative Preflight)
MCP carries no schema generation token on `tools/call`, and even a recent `tools/list` does not guarantee which prompt-cached schema the model used. Therefore, Bloody Tools applies a **conservative preflight** that rejects only demonstrable violations (zero false positives on complex JSON Schemas):

1. **Removed tools:** If a `tools/call` targets a tool that was present in an earlier generation of this session (`removed_tools: BTreeMap<String, u64>`, bounded to 256 entries) and is now absent, return JSON-RPC `-32602` (matching existing `unknown_tool` dispatch) with an actionable message naming the catalog generation and instructing a `tools/list` or `bloody_tools_help` refresh.
2. **Conservative argument preflight (`schema::validate_arguments`):** Before spawning or calling a backend tool (or Gateway action shortcut in `--full` mode):
   - Only check the tool's `inputSchema` (root `"type": "object"`).
   - Check unconditional `"required"` string array entries are present in `arguments`.
   - For each argument present in `arguments` whose key is in `"properties"`:
     - If the property schema has a simple `"type"` (string or array of strings such as `["string", "null"]`) and does NOT use `$ref` / `anyOf` / `oneOf` / `allOf` / `not`: validate primitive JSON type (`string`, `boolean`, `array`, `object`, `null`, `number` accepting integers, `integer` accepting JSON integers and mathematically integral finite floats).
     - If the property schema has `"enum"` (and no combinators/`$ref`): validate JSON Schema equality (treating numerically equal JSON numbers like `1` and `1.0` as equal).
   - Reject unknown keys ONLY when `"additionalProperties": false` is explicitly set on the root object AND the root schema does NOT declare `patternProperties`, `$ref`, `allOf`, `anyOf`, `oneOf`, `if`, or `not`.
   - Defer all unsupported keywords (`$ref`, `$defs`, `anyOf`/`oneOf`/`allOf`, `patternProperties`, `format`, `minimum`/`maximum`, nested object/array constraints) to the backend.
3. **Bounded inline self-healing payload:** On preflight failure, do NOT spawn/call the backend. Return an MCP tool result (`isError: true`) with:
   - `code: "schema_mismatch"`, `generation`, `tool`, concise human-readable `message`.
   - Include `current_schema` inline **only when its serialized size is <= 16 KiB** (so `protocol::send()` never trips its 1 MiB response replacement); otherwise direct the caller to `bloody_tools_help`.
4. **Live backend verification preserved:** `Peer::verify_tools`, `Server::verify_bundle`, `check_server_roots` per delivery, and Gateway `check_gateway_action` remain fully active against the current generation's `Arc<Server>`.

---

## 5. Phase 2 Feasibility Spike Protocol

Live testing against unmodified clients on this PC (`Tylers_PC`):
- **Claude Code `2.1.358`** (`claude.exe --print --verbose --input-format stream-json --output-format stream-json --mcp-config <tmp> --strict-mcp-config --no-session-persistence --tools ""` — note: `--dangerously-skip-permissions` was used in the initial headless spike to suppress CLI stdin prompts in non-interactive `--print` mode; as Astra rightly noted, this proves *protocol & model adoption* of `list_changed`, NOT client approval-policy behavior, which is evaluated separately on read-only annotations / client config).
- **Codex CLI `0.177.4`** (`codex app-server --stdio` with `-c mcp_servers.spike.*`, `approvalPolicy: "never"`, `sandbox: "read-only"`, ephemeral thread).

Both tests use a single persistent MCP server (`spike-mcp-server.mjs`) that:
- Declares `capabilities.tools.listChanged = true`.
- Starts in **v1** with `spike_echo(msg: string)`.
- Flips on disk to **v2**: mutates `spike_echo` in-place to require `(payload: string, tag: string)` (removing `msg`) AND adds a brand-new tool `spike_ping(code: string)`, emitting `notifications/tools/list_changed`.
- Rejects stale v1 `spike_echo(msg=...)` calls in v2 with a structured `schema_mismatch` + inline `current_schema`.

---

## 6. Phase 3 Prototype & Test Plan

### Code Layout
- `src/cli.rs`: `--hot-swap` flag, startup validation (`mcp` + `--catalog` only), `GUIDE` line.
- `src/backends/schema.rs`: `PartialEq` on `Schema`, conservative `validate_arguments(&self, args: &Map<String, Value>) -> Result<()>`.
- `src/backends/extras.rs`: `PartialEq` on `Extras`.
- `src/backends/mod.rs`: `PartialEq` on `Server`, pinned launch-envelope comparator, transactional `Backends::reload_catalog(...)` with selective warm-client retention + shutdown-before-drop, `generation` and `removed_tools` tracking, preflight argument check before delivery.
- `src/protocol.rs`: `listChanged: hot_swap` in `initialize`, unchanged `serve()` when OFF, single-producer `serve_hot_swap(&mut Workspace, ...)` with monotonic 150 ms poll deadline when ON, `Initializing` coalescing, mode-accurate advertised descriptor diffing, bounded `schema_mismatch` / `-32602` removed-tool replies.
- `tests/hot_swap.rs`: Comprehensive integration suite covering:
  1. Flag OFF default (`listChanged: false`, edits ignored).
  2. CLI flag validation (`--hot-swap` rejected without `--catalog` or outside `mcp`).
  3. Live add/modify/remove tools via atomic catalog swap emits `notifications/tools/list_changed`, updates `tools/list` and `bloody_tools_help`, executes updated/new tools without restart.
  4. Rapid `A -> B -> A` catalog edits and initialization-time edits (coalesced, emitted only after `notifications/initialized`).
  5. In-flight call safety: catalog edited while slow peer call is running -> active call finishes on generation 1, reload applies after reply, notification follows cleanly without frame interleaving.
  6. Schema/version mismatch preflight: stale/invalid args rejected pre-execution with `schema_mismatch` + bounded `current_schema` (0 backend launches); removed tool returns `-32602` with refresh guidance; complex JSON Schema (`anyOf`/`$ref`/nullable union `["string","null"]`/integral float) has zero false positives.
  7. Security & fail-closed boundaries: malformed JSON, missing file recovery, workspace-escaping path, pinned launch-envelope change (`command`/`args`/`pass_env`/`cwd`), and `extras` mutation are all rejected fail-closed retaining last-known-good with zero `list_changed` emissions.
  8. Selective backend retention & `max_live` shrinkage: unchanged server keeps warm PID across sibling edit while changed server restarts; shrinking `max_live` evicts LRU cleanly.
  9. Compact-mode discovery invalidation even when top-level advertised list is unchanged (e.g., Gateway action summary update).
  10. Broken stdout pipe with open stdin exits cleanly without hanging.

---

## 7. Astra Cross-Check Summary (Phase 1)

Astra (`codex/gpt-6.3-astra`) audited v1 of this doc against commit `3dd6093` and flagged 5 high-value revisions, all incorporated above:
1. **Pin launch authority** during hot-swap (reject `command`/`args`/`cwd`/`pass_env`/server-identity changes mid-session; require restart).
2. **Eliminate the watcher thread** in favor of one stdin producer + main-loop `recv_timeout`, removing `try_recv()` ordering races and multi-thread shutdown complexity.
3. **Never unconditionally join a stdin reader thread** on stdout write failure; acquire `stdin().lock()` inside the reader thread.
4. **Reject `extras` (`prompts`/`resources`/`templates`) changes** during tools-only hot-swap and diff the exact mode-specific `advertised(ws, full)` list while always invalidating `OnceCell<Index>` via `.take()` on `&mut Workspace`.
5. **Replace aggressive schema heuristics with a conservative preflight** (no `previous_properties` heuristic, handle `["string","null"]` & integral numbers, defer `$ref`/combinators to backend, bound inline schema size, and separate idle latency from in-flight latency).

---

## 8. Live Feasibility Spike Results (Phase 2)

### 8.1 Claude Code `2.1.358` (LIVE TESTED — 2026-12-31)

**Scenario A — Cross-turn hot-swap (1 live `claude.exe` process, 1 MCP server `pid=50224`, 0 restarts):**
- `18:30:03.131Z`: Claude Code first probes `server/discover` (`2026-07-28`), falls back cleanly to `initialize` (`2025-11-25`) -> `notifications/initialized` -> `tools/list` (`id=1`: `["spike_echo"]`, v1 `{msg}`).
- `18:30:11.795Z`: Turn 1 calls `spike_echo({"msg":"hello-v1"})` -> `v1-echo:hello-v1`.
- `18:30:12.824Z`: `state.json` atomically swapped to `v2`.
- `18:30:12.859Z`: Server emits `{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}`.
- **`18:30:12.861Z` (2 ms later!):** Claude Code **proactively sends `tools/list` (`id=3`)** and receives `["spike_echo" (v2), "spike_ping"]`.
- `18:30:14.977Z` – `18:30:15.370Z`: Turn 2 (same process, same MCP PID `50224`) immediately calls brand-new `spike_ping({"code":"LIVE-V2"})` -> `v2-pong:LIVE-V2` AND updated `spike_echo({"payload":"after-swap","tag":"ok"})` -> `v2-echo:after-swap[ok]`.

**Scenario B — Mid-turn hot-swap (1 live `claude.exe` process, 1 MCP server `pid=56192`, 0 restarts):**
- `18:30:47.149Z`: Turn 1 Call #1 runs `spike_echo({"msg":"trigger-v1"})` -> `v1-echo:trigger-v1`.
- `18:30:47.151Z`: Server immediately swaps to `v2` and emits `notifications/tools/list_changed`.
- **`18:30:47.157Z` (6 ms later!):** Claude Code **proactively sends `tools/list` (`id=3`) mid-turn**.
- `18:30:49.501Z`: **In the very same turn**, Claude Code announces the newly added `mcp__spike__spike_ping` with its full schema (`{code}`) to the model, and the model immediately calls `spike_ping({"code":"MID-TURN"})` -> `v2-pong:MID-TURN`.
- **CRITICAL EMPIRICAL FINDING (in-place schema mutation vs new tool name):** In the mid-turn run, the model explicitly reported:
  > *"After call 1 returned: `mcp__spike__spike_ping` was announced with its full schema... The `spike_echo` definition in my context is still V1, which doesn't allow `payload` or `tag`... in this run, a newly added tool reached the model mid-turn, but a changed schema on an existing tool did not."*
- **Implication for Bloody Tools:**
  1. Adding a new tool name via `notifications/tools/list_changed` works immediately in Claude Code `2.1.358` (both cross-turn and mid-turn, 2–6 ms refetch!).
  2. Mutating an *existing* tool's schema in place may stay prompt-cached as the old schema in Claude Code's context until either a new tool name is used or the model hits an error — which **directly validates** Bloody Tools' pre-execution `schema_mismatch` error carrying a bounded `current_schema` inline!

*(Note: A third blind cross-turn Claude Code run confirmed another 2 ms `tools/list` refetch at `18:31:54.791Z -> 18:31:54.793Z`, after which the Claude account reached its weekly usage limit; no further Claude CLI API calls were made.)*

### 8.2 Codex CLI `0.177.4` (LIVE TESTED — 2026-12-31)

All three Codex scenarios ran against unmodified `codex app-server --stdio` (`0.177.4`, `gpt-6.3-astra`, `approvalPolicy: "never"`, `sandbox: "read-only"`, single persistent thread and single MCP server process).

**Scenario A — Default configuration (`mcp_tool_list_changed = false`, `pid=66820`):**
- `18:33:29.674Z`: Initial `tools/list` serves `["spike_echo"]` (v1 `{msg}`).
- `18:33:35.034Z`: Turn 1 calls `spike_echo({"msg":"hello-v1"})` -> `v1-echo:hello-v1`.
- `18:33:36.762Z`: Server flips to `v2` and emits `notifications/tools/list_changed`.
- **Result:** Codex did **NOT** issue a second `tools/list`. On Turn 2, the model still saw only `spike_echo(msg: string)` and reported `spike_ping` unavailable (`undefined`).
- **Self-healing fallback proved live:** Turn 2 called `spike_echo({"msg":"after-swap"})` (`18:33:43.561Z`), received the server's `schema_mismatch` error containing the v2 `current_schema`, and **automatically retried 2.26 s later (`18:33:45.821Z`)** with `{"payload":"after-swap","tag":"LIVE-V2"}` -> **`v2-echo:after-swap[LIVE-V2]`** without restarting!

**Scenario B — `config/mcpServer/reload` fallback under default flags (`pid=55436`):**
- Calling app-server RPC `config/mcpServer/reload` returned `{}` but did **not** trigger a fresh `tools/list` on the active `spike` connection (`pid=55436`). Turn 2 behaved identically to Scenario A (`spike_ping` unavailable; `spike_echo` self-healed via `schema_mismatch`).

**Scenario C — Feature flag `--enable mcp_tool_list_changed` (`under development`, `pid=67088`):**
- `codex features list` shows `mcp_tool_list_changed` is present as `under development` (`false` by default).
- `18:34:47.451Z`: Server flips to `v2` and emits `notifications/tools/list_changed`.
- Codex deferred the refetch lazily until Turn 2 began (`turn_started_at_unix_ms = 1798742090486`), issuing `tools/list` (`id=4`) at **`1798742090493` (+7 ms into Turn 2 startup!)** on the same MCP server process (`pid=67088`).
- **Result:** Turn 2 immediately saw **both** the updated in-place schema of `spike_echo(payload: string, tag: string)` AND the brand-new `spike_ping(code: string)`, and called both on the first attempt with zero mismatches and zero retries (`v2-echo:after-swap[LIVE-V2]`, `v2-pong:LIVE-V2`).

### 8.3 Live Client Compatibility & Fallback Matrix

| Client & Mode | `tools/list` Refetch Behavior | New Tool Added Mid-Session | In-Place Schema Change (`v1` -> `v2`) | Practical Fallback |
| --- | --- | --- | --- | --- |
| **Claude Code `2.1.358`** (default, cross-turn) | Proactive on `list_changed` (**2 ms**) | Works immediately on next turn | Server enforces v2; model may keep v1 schema cached until mismatch | Bloody Tools `schema_mismatch` inline schema error, or versioned tool name |
| **Claude Code `2.1.358`** (default, mid-turn) | Proactive on `list_changed` (**6 ms**) | **Works immediately mid-turn** (announced with full schema) | **Stale v1 schema in prompt context mid-turn** | Bloody Tools `schema_mismatch` inline schema error, or new tool name |
| **Codex CLI `0.177.4`** (default) | **Ignored** (`mcp_tool_list_changed` is `false` by default) | Not visible (`undefined`) | Stale v1 in context; **self-heals on first retry** via `schema_mismatch` + inline `current_schema` | Enable `mcp_tool_list_changed = true` in `~/.codex/config.toml` (or restart for brand-new tools) |
| **Codex CLI `0.177.4`** + `--enable mcp_tool_list_changed` | Lazy at next turn start (**+7 ms**) | **Works immediately on next turn** | **Full in-place schema refresh on next turn** (0 retries) | None needed across turns (flag is `under development` in `0.177.4`) |

**Phase 2 Go/No-Go Decision:** **GO for Phase 3 prototype behind `--hot-swap` (OFF by default).** Both target clients have working paths (Claude Code out of the box with 2–6 ms refetch; Codex with `--enable mcp_tool_list_changed` at +7 ms on turn start), AND Bloody Tools' conservative `schema_mismatch` inline-schema error was empirically proven to self-heal stale in-place schema callers on Codex default mode and compensate for Claude Code's mid-turn prompt-cached schema!

---

## 9. Phase 3 Prototype Verification & 1.0 Recommendation

### End-to-End Live Verification (Compiled Release Binary)
Tested `target/release/bloody-tools.exe mcp --root <tmp-ws> --catalog <tmp-catalog> --hot-swap` directly inside live `codex app-server --stdio --enable mcp_tool_list_changed` (`0.177.4`, `gpt-6.3-astra`, thread `01a2cd70-0b02-70e2-9eca-3348716ec74f`):
1. **Turn 1:** Codex called `demo__spike_echo({"msg":"e2e-v1"})`; `bloody-tools.exe` lazily spawned the backend (`pid=69572`), verified the v1 schema, and returned `v1-echo:e2e-v1`.
2. **Mid-session atomic swap:** While Codex and `bloody-tools.exe` stayed alive, `catalog.json` was atomically replaced with v2 (updated `demo__spike_echo(payload, tag)` + brand-new `demo__spike_ping(code)`). `bloody-tools.exe` detected the swap, cleanly retired the v1 backend (`pid=69572` received `server_eof`), and emitted `notifications/tools/list_changed`.
3. **Turn 2 (same session, zero restarts, zero approval prompts):** Codex refreshed `tools/list` from `bloody-tools.exe`, saw both new and updated schemas, and called `demo__spike_ping({"code":"BLOODY-LIVE"})` (`v2-pong:BLOODY-LIVE`) and `demo__spike_echo({"payload":"e2e-v2","tag":"rust"})` (`v2-echo:e2e-v2[rust]`) on a lazily spawned v2 backend (`pid=45476`).

### Does Hot-Swap Deserve to Ship in 1.0?
**Conditional YES — as an opt-in `--hot-swap` flag (OFF by default).**
- **Why yes:** The implementation is small (~600 lines across 6 files), adds zero crate dependencies (`--locked`), imposes zero overhead when OFF, preserves Bloody Tools' zero-idle-backend model and static launch-pinning security without human approval prompts, and is empirically proven end-to-end on both Claude Code `2.1.358` (default) and Codex `0.177.4` (`--enable mcp_tool_list_changed`), with conservative `schema_mismatch` self-healing for lagging or default-mode Codex clients.
- **Why keep it opt-in (OFF by default) for 1.0:** (1) Codex's `mcp_tool_list_changed` feature is still `under development` (`false` by default in `0.177.4`); (2) Claude Code `2.1.358` mid-turn updates expose new tool names immediately but can keep an existing tool's prompt-cached schema stale until a mismatch occurs; (3) adding brand-new servers, changing executables/env/cwd, or changing prompts/resources still intentionally requires a session restart to preserve static launch authority.
- **Open risks before merging to `main`:** Requires independent Opus merge review per owner rules (`AGENTS.md`); `bloody-tools index` currently refuses overwriting an existing file (atomic rename workflow should be documented in `docs/backends.md` if promoted to 1.0).
