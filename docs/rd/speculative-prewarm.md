# Speculative Pre-Warming for Bloody Tools (1.0 R&D Track)

- **Branch:** `rd/speculative-prewarm` (base `3dd6093`)
- **Status:** Phase 1 — Design Complete (cross-checked by Codex Astra; ready for Phase 2 spike)
- **Feature flag:** `--speculative-prewarm` (OFF by default)

## 1. Goal and Project Compass

Bloody Tools cuts idle MCP memory from ~260–332 MiB (two direct `npx` Node servers) down to ~2.04 MiB by answering `tools/list` from a cached catalog and spawning backend servers lazily on demand (`docs/performance.md`). The cost of lazy start is cold-start latency on the first call to a server and after idle expiry or LRU eviction:

- **Native Blood tools (`memory`, `thinking`, `time`):** ~0.9–5 ms ready time.
- **Prepared Node 26 single-file bundles + compile cache:** ~47–51 ms switch median on Windows 11.
- **Unbundled Node / `npx` / Python MCP servers:** ~85–970 ms first-call / switch median.

**Goal:** Watch the agent's recent tool calls (and any non-breaking conversation/metadata signal available to the stdio proxy) to predict the next 1–3 likely tools/servers and start/warm those MCP servers *during the LLM's think time* before they are called — turning cold-start latency into a bounded caching problem.

### Skill Eval (`project-compass`)

- **Why:** Speculative pre-warming trades RAM and process churn on tight-memory hosts (~4 GiB free on `Tylers_PC`) for lower cold-start latency. Shipping it without proving it beats simpler config tuning (`max_live`, `idle_ms`) would dilute Bloody Tools' core value proposition.
- **What:** Establish explicit principles, measurable pass/fail/inconclusive thresholds, baseline alternatives (including non-speculative retention tuning), and a controlled empirical spike before committing to a prototype or 1.0 ship recommendation.

### Design Principles

1. **Zero approval prompts in normal use (Hard Rule):** Prefer static capability checks (`check_server_roots`, explicit catalog allowlists, read-only `initialize` + `tools/list` warmup) over interactive prompts or speculative tool execution. **Never** speculatively execute `tools/call`, `prompts/get`, or `resources/read`. *Exception:* none.
2. **Preserve idle-zero memory:** Prefer starting zero backends on `initialize` and `tools/list` over eager session prewarming, because Bloody Tools' defining benefit is ~2 MiB idle RAM. *Exception:* none.
3. **Never silently weaken operator bounds:** Prefer respecting `max_live`, `server.idle_ms` (`warm_ttl = min(prewarm_ttl_ms, server.idle_ms)`), `idle_ms == 0` opt-out, and never evicting a claimed live server speculatively over aggressive background retention.
4. **Opt-in and strictly bounded:** Prefer a feature flag OFF by default (`--speculative-prewarm`) with hard slot, TTL, and error-backoff caps over implicit background spawning.
5. **Beat the simplest alternative:** Prefer shipping speculative prewarming in 1.0 only if it delivers meaningful latency savings over simply tuning `max_live` and `idle_ms` at acceptable incremental RAM-seconds.

### Project Goals and Guardrails

Intended user: an AI coding agent (Claude Code, Codex, T3 Code) running through `bloody-tools mcp` or `bloody-tools rpc` against 2–8 configured MCP servers on a developer workstation with limited free RAM.

| Metric | Baseline (Today) | Ship Target | Inconclusive Band | No-Ship Trigger | Guardrail |
| --- | --- | --- | --- | --- | --- |
| Search-routing accuracy (64-q & 72-q sets) | 0% (no predictor) | Precision@1 >= 85% & macro per-server accuracy >= 75% on backend queries; Recall@3 >= 90% | 75–85% Precision@1 | Precision@1 < 75% or FP > 5% on native/negative queries | Evaluate on both 64-q and full 72-q `c14bf1b` sets + adversarial overlap cases |
| Session prewarm hit rate (claimed / launched) | N/A | >= 65% | 50–65% | < 50% | Separate claimed hits from fully-ready hits |
| Net blocked-time reduction vs tuned retention | 0% | >= 25% of remaining cold-start wait eliminated on slow (`>= 250 ms`) servers | 10–25% | < 10% net improvement over tuned `max_live` / `idle_ms` | Report both per-hit cold-start reduction and total session wall-clock share |
| Incremental RAM cost | 0 MiB-s | <= 1.5x matched `longer-idle` MiB-s on slow profiles; <= 1 speculative slot by default | 1.5–2.5x | > 2.5x or peak exceeds `max_live` | 0 servers started on `tools/list`; all processes exit after idle/EOF |
| Safety & delivery semantics | 0 prompts | 0 approval prompts; 0 speculative `tools/call`; 0 double-delivery regressions | N/A | Any safety or `outcome_unknown` regression | Hard fail on any violation |

---

## 2. Prior Art and Honest Novelty Assessment

### Prior Art

1. **Serverless Cold-Start Pre-Warming:**
   - *Shahrad et al., "Serverless in the Wild" (USENIX ATC 2020)* characterized production Azure Functions workloads and introduced a hybrid histogram policy combining keep-alive windows with predictive pre-warming based on inter-arrival distributions.
   - *Roy et al., "IceBreaker" (ASPLOS 2022)* combined time-series invocation prediction with cost-aware keep-alive decisions, showing that unpredictable workloads should not pay continuous keep-alive costs.
   - *Snapshot/CRIU Standby (Firecracker, Blaxel, serverless sandboxes)* restores initialized memory snapshots (<25 ms), which requires hypervisor/Linux checkpoint infrastructure unavailable to portable unprivileged stdio MCP processes on Windows and macOS.
2. **MCP Lazy-Loading Proxies and Dynamic Tool Hydration (2025–2026):**
   - Open-source proxies (`voicetreelab/lazy-mcp`, `RaiAnsar/mcp-gateway`, `sarthakpranesh/mcp-lazy-proxy`, `keybrdist/opencode-lazy-loader`) and deferred tool search in coding agents primarily target **context-window token bloat** and lazy activation; they either keep servers alive once started or pay cold start on demand.
3. **Speculative Tool Execution for LLM Agents (2025–2026):**
   - Recent papers (e.g., *PASTE / "Act While Thinking"*, Mar 2026; *Optimizing Agentic LM Inference via Speculative Tool Calls*, Dec 2025; *Speculate with Memory / Speculative Macro Commit*, 2026 — note: exact implementation details from primary PDFs were not audited line-by-line during Phase 1) speculatively **execute** read-only tools while the LLM is generating tokens, gated by confidence and idempotency rules.

### Honest Novelty Assessment

- **Not fundamentally novel as an idea:** Predictive pre-warming of cold-starting processes is established serverless engineering, and overlapping agent I/O with LLM think time is active literature.
- **Defensible, distinct contribution for Bloody Tools:** Bounded, **handshake-only** prewarming (`initialize` + `notifications/initialized` + `tools/list` schema verification) driven purely by proxy-visible JSON-RPC signals inside a lazy stdio MCP multiplexer.
- **Honest safety boundary (revised per Astra cross-check):** Handshake-only speculation guarantees **zero speculative `tools/call`, `prompts/get`, or `resources/read` executions** and **zero approval prompts from Bloody Tools**. It does **not** guarantee that an arbitrary third-party executable has zero startup side effects (a server's own boot path could still touch caches, open network connections, or read configured credentials). Therefore prewarming stays strictly opt-in, scoped to trusted catalogs, and skips `idle_ms == 0`.
- **Honest premise risks (revised per Astra cross-check):**
  1. **Compact MCP already advertises every ordinary backend tool (`src/protocol.rs:99`):** `advertised()` emits `ws.backends.tools()` directly in `tools/list` even in compact mode! Only **cached Gateway actions** (and RPC `help` or agents searching when unsure of a tool name) actually require `bloody_tools_help`. In `--full` MCP mode, `bloody_tools_help` is not even advertised. Thus help-signal frequency in real sessions can be much lower than intuition suggests — measuring the **opportunity rate** first is mandatory.
  2. **Prepared Node vs slow servers:** Bloody Tools' prepared Node bundles already switch in ~47–51 ms (`docs/performance.md`), while ordinary `Client::drop()` shutdown can wait up to ~120–160 ms. A misprediction on a prepared server can cost more cleanup/churn time than the 47 ms cold start it aimed to save! The real payoff ceiling is on slow unbundled `npx`/Python servers (300–970 ms), which also consume the most RAM (~110–180 MiB) when mispredicted.

---

## 3. Proxy-Visible Signals & Predictor Design

Inside `src/protocol.rs`, Bloody Tools receives JSON-RPC frames on `stdin` (`mcp` and `rpc` modes only; one-shot `call` and CLI commands never prewarm).

### Tier 1: Zero-Client-Change Signals

1. **Exact Help Lookup (`bloody_tools_help { name }` in compact MCP; `help { name }` in RPC):**
   - Triggered ONLY when `discover()` succeeds and resolves `name` to a configured backend tool or cached Gateway action (normalized to its owning server `alias`). Excludes failed lookups, empty queries, and full listings (`{}`).
   - **Signal strength:** Highest (`confidence = 0.95`). Predicts `[alias]`.
2. **Search Query Lookup (`bloody_tools_help { query }` in compact MCP; `help { query }` in RPC):**
   - Uses `discovery::Index` with explicit score reporting (`search_scored`) and explicit handling of the exact-name shortcut (`Index::search` line 102, which bypasses scoring and can return multiple aliases on duplicate tool IDs).
   - Emits top 1–3 distinct backend aliases ONLY when:
     - Top match is unambiguous (not a tie across multiple aliases on an exact short ID unless `max_prewarm` allows), AND
     - Top backend score passes an absolute threshold tuned on `tune.jsonl` and verified on `held-out.jsonl` (and checked for catalog-size invariance), AND
     - If top-1 is a native Bloody Tools command, no backend is prewarmed unless a backend candidate is within a strict margin (default: native top-1 suppresses speculative backend launch to keep false positives <= 5%).
3. **Online Tool-Call Sequence Predictor (Recent History Window):**
   - Tracks the last $W = 16$ tool invocations across native tools (`native:grep`, `native:edit`, `native:git`, etc.), backend tools (`alias__tool`), prompts, and resources.
   - Computes empirical transition confidence with conservative small-prior smoothing ($\alpha = 0.25$ over observed outgoing targets rather than uniform Laplace over all servers, fixing the $3/6 = 0.50$ bug Astra flagged), requiring both minimum support `obs >= 2` and posterior `P(server | prev) >= 0.60` (2nd-order bigram backoff when bigram `obs >= 2`).
   - Only predicts a server `s` that is **not already live**.
   - **Spike hypothesis to test honestly:** Does this sequence predictor actually outperform simply raising `max_live` / `idle_ms` on realistic `--full` sessions? If not, drop it from the prototype!

### Tier 2: Optional Non-Breaking Client Signal (Documented Extension)

- Standard MCP `params._meta` can optionally carry a sanitized hint (`params._meta.bloody_tools_prewarm_hint`) from a cooperating orchestrator such as T3 Code. Not required for Tier 1 and not assumed in Phase 2 benchmarks.

---

## 4. Revised Lifecycle & Concurrency Architecture (Per Astra Review)

To preserve 100% of Bloody Tools' existing `Delivery` / `outcome_unknown` guarantees, Windows `Hidden` console serialization, and `RefCell` ownership:

### 4.1 Explicit Pending Warmup Slot + Rendezvous Channel Preserved

1. **Keep `Client`'s rendezvous channel (`sync_channel(0)`) untouched for real requests.** Never put a real `Request::Call` behind a buffered channel where a worker disconnect could be misclassified as `Undelivered` and cause double execution.
2. **Add `Request::Warm` to `Peer::execute` (`src/backends/wire.rs`):**
   - Runs `self.discover(&mut budget)` to populate `self.tools` (verifying `serverInfo.name` and allowed tool schemas against the catalog) and returns immediately.
   - **Never** reuses `Request::List` (which executes Gateway `tools/call` metadata calls in `src/backends/gateway.rs:43`).
   - Subsequent real calls still run `self.verify_tools()` as before.
3. **Dedicated Warmup Coordinator (`PendingWarm`):**
   - Spawning (`verify_bundle`, `check_server_roots`, `Managed::spawn`, and Windows `Hidden` console handling) stays serialized on the protocol thread right after `protocol::serve` flushes the current reply to `stdout`. (To avoid any cross-thread console reuse hazard in `src/backends/console.rs`, speculative launches use their own `CREATE_NO_WINDOW` path without sharing the process-wide `Hidden` console.)
   - The spawned `Client` is moved into a lightweight background warmup thread that executes `client.request_with_timeout(Request::Warm, warm_timeout)` (bounded by an explicit watchdog `min(server.timeout_ms, warm_ttl)` so a hung backend is killed cleanly) and sends `Result<Client>` over a one-shot completion channel (`mpsc::Receiver<Result<Client>>`).
   - The protocol thread retains a `cancel` handle (`Arc<Process>` + `shutdown` trigger) alongside the receiver in `Backends`.
4. **Demand & Eviction State Machine in `Backends`:**
   - Slots counted against `max_live` = `live.len() + pending_warm.len()` (never exceeds `max_live`).
   - **Never evict a claimed live server speculatively.** A speculative prewarm starts ONLY when:
     - `--speculative-prewarm` is enabled,
     - `server.idle_ms > 0`,
     - alias is not in `prewarm_disabled` (session failure circuit breaker),
     - alias is not already in `live` or `pending_warm`,
     - alias's calibrated `discover_ms` (if measured) is `>= min_cold_ms` (default 20 ms),
     - `check_server_roots(...)` passes,
     - `pending_warm.len() < max_prewarm`, AND
     - there is a free slot (`live.len() + pending_warm.len() < max_live`) after reaping any already-stopped entries.
   - **When a real `deliver(alias, request)` arrives:**
     - **Case A (alias in `pending_warm`):** Wait on the one-shot completion channel up to `server.timeout_ms`.
       - If warmup succeeds -> receive ready `Client`, promote to claimed `live`, and dispatch `request` via normal rendezvous `client.request(request)`! Because no real request was ever sent during warmup, if warmup fails or times out, we cleanly mark `alias` in `prewarm_disabled` (on schema/identity/startup error) and fall back to a fresh foreground `Client::start` — **zero risk of double execution or false `outcome_unknown`!**
     - **Case B (alias in `live`):** Reap if dead; otherwise claim (clear `speculative` flag, switch idle behavior to normal `server.idle_ms`) and deliver normally.
     - **Case C (alias not live and slots full):** Demand eviction order: (1) stopped entries, (2) pending/unclaimed speculative entries (cancel + drop), (3) claimed LRU entry.
   - **Exclusive interruption (`disconnect_if_exclusive()`):** When Blood data tools, Browser, or Firecrawl run with `max_live == 1`, cancel and drop any `pending_warm` entries alongside `live`.
   - **Speculative TTL:** Strictly `min(prewarm_ttl_ms, server.idle_ms)` so Bloody Tools never keeps a server alive longer than the operator's configured `idle_ms`.
   - **Shutdown on EOF (`Drop for Backends`):** Signal shutdown/cancel on all `live` and `pending_warm` entries in parallel BEFORE waiting on any grace period.

---

## 5. Phase 2 Feasibility Spike Plan

Per **Explain the Number** and **Benchmark Checklist**, we freeze the evaluation sets and policies before tuning:

1. **Search-Routing Accuracy Evaluation (64-q AND full 72-q `c14bf1b` sets + adversarial cases):**
   - Measure `discovery::Index` routing accuracy across 40 backend queries (28 Gateway + 12 other backends), 26 native queries (and the 18-native 64-q slice), 6 out-of-scope negative queries, plus adversarial overlap cases (e.g., native memory diagnostics vs graph memory, native search vs Gateway search, duplicate tool IDs across aliases).
   - Report overall Precision@1, Recall@1..3, **macro per-server accuracy** (to control for the 70% Gateway majority), and false-positive prewarm rate on native/negative/adversarial queries.
2. **Opportunity-Rate & Policy Comparison across Realistic Sessions:**
   - First measure the **oracle upper bound** (what fraction of cold calls even have a preceding signal, a free slot, and enough lead time?).
   - Compare 6 policies under matched `max_live` (`1` and `2`) and `idle_ms` (`5000` and `15000`):
     - `lazy` (baseline today)
     - `longer-idle` (`idle_ms=15000`, non-speculative alternative)
     - `exact-help` (only `help(name)`)
     - `help-all` (`help(name)` + gated `help(query)`)
     - `hybrid` (`help-all` + online sequence predictor)
     - `oracle` (perfect next-server lookahead within slot budget)
3. **Real OS Process Benchmarks on Windows 11 (`Tylers_PC`):**
   - Run real `node.exe` (`examples/prewarm_stub.mjs`) across 3 realistic startup/RAM profiles:
     - **Fast / Blood-like** (~10 ms, ~5 MiB — verifies latency-aware skip)
     - **Prepared-Node-like** (~50 ms, ~30 MiB — matches `docs/performance.md` 47–51 ms)
     - **Slow `npx`/Python-like** (~450 ms and ~800 ms, ~100–150 MiB — matches `docs/performance.md` 807–959 ms)
   - Alternate runs (`A, B, A, B`, >= 5 paired runs), verify zero errors and real backend execution counts, measure help-reply latency overhead, blocked call time, total session wall time, peak private memory, and incremental MiB-seconds.
   - Check clean exit (zero leftover Node processes, zero leftover console hosts).
