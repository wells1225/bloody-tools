# Speculative Pre-Warming for Bloody Tools (1.0 R&D Track)

- **Branch:** `rd/speculative-prewarm` (base `3dd6093`)
- **Status:** Phase 3 measured. Keep lazy startup for 1.0. See sections 6 and 7.
- **Prototype flag:** `--speculative-prewarm` (off by default on this R&D branch)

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

## 6. Phase 2 Feasibility Spike Results

**No-go for a Phase 3 runtime implementation.** With two slots and 15 s idle, help-all and hybrid each removed 10 of 47 cold waits (21.28%). The target was 25%. Exact-help removed five (10.64%). With one slot and 15 s idle even perfect lookahead removed only six of 61 (9.84%). Keep lazy startup and the current defaults. Where memory permits, test longer retention first. The switch in section 1 remains a proposal.

The strongest case for continuing is a slow server that follows frequent help lookups. In the two-slot, 15 s replay, eight of the ten help hits came from just two compact traces. Directly advertised tools produced no hits in the added trace at that setting. Before reconsidering a runtime change, use opt-in, offline trace replay to check actual help frequency and free slots. Reopen only if representative sessions clear the section 1 targets against tuned retention. The first candidate would be handshake-only warming after resolved help on slow, explicitly opted-in servers. Drop sequence prediction and eager starts.

### Reproduce the measurements

On Windows 11 with Node on PATH, run these commands in the checkout. The executable writes JSON to stdout and Markdown to stderr. The JSON includes ranked candidates, per-trace counters, both baseline comparisons, and raw process samples. On other operating systems the example runs only A and B.

```powershell
cargo build --release --locked -j 2 --example prewarm_spike
Start-Process -FilePath (Resolve-Path target/release/examples/prewarm_spike.exe) -WindowStyle Hidden -Wait -PassThru -RedirectStandardOutput target/prewarm.json -RedirectStandardError target/prewarm.md
```

Measured on Tylers_PC, Windows build 26300, 16 logical processors, Rust 1.100.1 and Node v24.20.0. Before timing, CPU utilization was about 15% and 6,172 MiB of memory was available. Two runs produced identical routing decisions and policy counters. The process tables below use the final run and retain all samples. No production prewarming path or new dependency was added.

### A. Server routing

The example uses the same `Index` ranking as production, all native commands, and 38 flat catalog entries. A deployment that enables fewer native commands can change term weights. The 64-question fixture has 32 questions per split. Adding the four omitted native questions per split from the current search files reproduced both historical `c14bf1b` splits exactly, checked by query and expected IDs.

The cutoff grid was 0 through 8 in 0.25 steps. Tune only on the first 32 questions. Require at least 85% precision and at most 5% false positives in each control group. Maximize correct top choices, then minimize launches, then choose the lowest cutoff. **The selected cutoff was 0**. The index already filters weak results. Blank queries, native winners and first-place ties across owners suppress launches. Exact names bypass scoring and use the same ambiguity check. No held-out or overlap question changed the rule.

P1 counts correct server choices among predictions on backend questions. R1 through R3 count correct choices among all backend questions, including abstentions, using the first one to three distinct aliases after gating. Only the first alias can launch. Macro accuracy averages the four servers' R1 values. False positives show launches over controls. The final row has four positive controls and 16 requests that should abstain.

| Set | P1 % | R1 % | R2 % | R3 % | Macro % | Native FP | Negative/overlap FP |
|---|---|---|---|---|---|---|---|
| tune | 100.0 | 95.0 | 95.0 | 95.0 | 87.5 | 0/9 | 0/3 |
| held-out | 100.0 | 85.0 | 85.0 | 85.0 | 94.64 | 0/9 | 0/3 |
| 64 | 100.0 | 90.0 | 90.0 | 90.0 | 91.07 | 0/18 | 0/6 |
| 72 | 100.0 | 90.0 | 90.0 | 90.0 | 91.07 | 0/26 | 0/6 |
| 72 held-out | 100.0 | 85.0 | 85.0 | 85.0 | 94.64 | 0/13 | 0/3 |
| 72 + collisions | 97.22 | 87.5 | 90.0 | 90.0 | 84.82 | 0/26 | 0/6 |
| overlap | 100.0 | 100.0 | 100.0 | 100.0 | 100.0 | n/a | 1/16 |

Held-out R3 **missed the 90% target** despite the pooled result. Native `write`, `count` and `health` won the three missed Gateway queries. Across all 72, Gateway scored 25/28, Warden 4/4, memory 4/4 and everything 3/4. Adding duplicate `echo`, `search_nodes` and `read` IDs moved “look up matching nodes” to Warden. The expanded catalog rejected ambiguous short IDs, but “list available tools” incorrectly chose everything. That is 6.25% of overlap controls and 80% precision across all five overlap launches. These small samples cannot establish a 5% field error ceiling.

### B. Opportunity and replay

Seven synthetic sessions contain 154 steps, 76 backend calls and 380.7 s of think time. The seventh, `compact_advertised_direct`, calls Warden and memory directly and looks up only cached Gateway actions. Help labels never drive a prediction. Exact-help checks the qualified name. Help-all adds the frozen search rule. Hybrid also uses the last 16 completed non-help invocations, with two-tool context first and one-tool fallback if support is below two. It counts backend aliases and a non-backend outcome, adds 0.25 per observed outcome and requires two observations of the winner and probability at least 0.60.

An opportunity is a lazy cold call immediately after a help reply with a free slot, an absent target and enough lead to finish before demand and expiry. “Eligible any” allows any preceding reply. Both divide by lazy cold calls. The oracle knows the next demand and starts at the last reply before it. Every gap is at least 800 ms, so earlier starts cannot add lead that matters here. A separate exhaustive check allowing the oracle to skip starts found the same minimum wait in all 84 trace/configuration pairs.

| Cold ms | Slots | Idle ms | Cold calls | Help before cold % | Eligible help % | Eligible any % | Oracle saving % |
|---|---|---|---|---|---|---|---|
| 50 | 1 | 5000 | 63 | 22.22 | 14.29 | 25.4 | 25.4 |
| 50 | 1 | 15000 | 61 | 22.95 | 6.56 | 9.84 | 9.84 |
| 50 | 2 | 5000 | 63 | 22.22 | 22.22 | 60.32 | 60.32 |
| 50 | 2 | 15000 | 47 | 27.66 | 21.28 | 31.91 | 31.91 |
| 250 | 1 | 5000 | 63 | 22.22 | 14.29 | 25.4 | 25.4 |
| 250 | 1 | 15000 | 61 | 22.95 | 6.56 | 9.84 | 9.84 |
| 250 | 2 | 5000 | 63 | 22.22 | 22.22 | 60.32 | 60.32 |
| 250 | 2 | 15000 | 47 | 27.66 | 21.28 | 31.91 | 31.91 |
| 800 | 1 | 5000 | 63 | 22.22 | 14.29 | 25.4 | 25.4 |
| 800 | 1 | 15000 | 61 | 22.95 | 6.56 | 9.84 | 9.84 |
| 800 | 2 | 5000 | 63 | 22.22 | 22.22 | 63.49 | 61.9 |
| 800 | 2 | 15000 | 47 | 27.66 | 21.28 | 31.91 | 31.91 |

The 800 ms, two-slot, 5 s case has 40 eligible lazy calls but only 39 oracle hits. Removing waits changes when other slots expire. The replay advances time through each blocked start. Demand evicts an unclaimed slot before the least recently used claimed slot. Speculation never evicts, occupies at most one slot and expires after the lesser of 5 s and the idle timeout. The simulation charges full profile memory from launch to eviction, expiry or EOF, including failed predictions. It assumes instant teardown, no startup failures and zero tool execution cost. Real cleanup and useful work can reduce the wall-time benefit.

Results by trace for the 800 ms profile with two slots and 15 s idle follow. Every claim was ready.

| Trace | Calls | Lazy cold | Exact hits | Help-all hits | Hybrid hits | Oracle hits |
|---|---|---|---|---|---|---|
| compact_coding_review | 6 | 6 | 2 | 5 | 5 | 5 |
| full_coding_review | 10 | 2 | 0 | 0 | 0 | 2 |
| compact_gateway_desktop | 14 | 3 | 2 | 3 | 3 | 3 |
| alternating_investigation | 20 | 20 | 0 | 0 | 0 | 1 |
| native_heavy_refactor | 2 | 1 | 1 | 1 | 1 | 1 |
| long_think_bursts | 14 | 10 | 0 | 1 | 1 | 1 |
| compact_advertised_direct | 10 | 5 | 0 | 0 | 0 | 2 |

At two slots, raising idle from 5 to 15 s alone cut 63 cold starts to 47. For the 800 ms profile it cost 35,505 extra MiB-s. Adding help-all at 15 s saved another 8,000 ms, or 1.91% of session time, for 735 extra MiB-s on top of 88,995. At 250 ms the same ten hits saved 2,500 ms (0.64%) for 964 extra MiB-s on top of 43,944. At 50 ms the gain was 500 ms (0.13%). No speculative policy exceeded its slot limit or 1.5 times the corresponding longer-idle memory. High hit rates reflect long think gaps and synthetic help followed by demand. The only waste was a hybrid launch in compact coding review with two slots and 5 s idle. Hybrid's three extra hits at 5 s came from the repeated full coding cycle and vanished at 15 s.

<details>
<summary>All 72 policy comparisons across seven sessions</summary>

The prepared, plain and heavy profiles use 50 ms / 30 MiB, 250 ms / 80 MiB and 800 ms / 150 MiB respectively. Lazy uses the row's idle timeout. Longer-idle always uses 15 s at the same slot count. “Avoided” and extra MiB-s compare with lazy. Savings are signed milliseconds and percentages of baseline blocked wait. Wall percentages divide by think time plus each baseline's wait. Hit rate is claims over launches, undefined without a launch. Waste counts unclaimed launches and their entire lifetime in MiB-s.

| Cold ms | Slots | Idle ms | Policy | Launch/claim/ready | Hit % | Avoided | Lazy ms / % | Longer ms / % | Wall % lazy / longer | Waste # / MiB-s | Extra MiB-s vs lazy |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 50 | 1 | 5000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | -100 / -3.28 | 0.0 / -0.03 | 0 / 0.0 | 0.0 |
| 50 | 1 | 5000 | longer-idle | 0/0/0 | n/a | 2 | 100 / 3.17 | 0 / 0.0 | 0.03 / 0.0 | 0 / 0.0 | 2421.0 |
| 50 | 1 | 5000 | exact-help | 3/3/3 | 100.0 | 3 | 150 / 4.76 | 50 / 1.64 | 0.04 / 0.01 | 0 / 0.0 | 109.5 |
| 50 | 1 | 5000 | help-all | 9/9/9 | 100.0 | 9 | 450 / 14.29 | 350 / 11.48 | 0.12 / 0.09 | 0 / 0.0 | 382.5 |
| 50 | 1 | 5000 | hybrid | 12/12/12 | 100.0 | 12 | 600 / 19.05 | 500 / 16.39 | 0.16 / 0.13 | 0 / 0.0 | 678.0 |
| 50 | 1 | 5000 | oracle | 16/16/16 | 100.0 | 16 | 800 / 25.4 | 700 / 22.95 | 0.21 / 0.18 | 0 / 0.0 | 951.0 |
| 50 | 1 | 15000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 50 | 1 | 15000 | longer-idle | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 50 | 1 | 15000 | exact-help | 1/1/1 | 100.0 | 1 | 50 / 1.64 | 50 / 1.64 | 0.01 / 0.01 | 0 / 0.0 | 43.5 |
| 50 | 1 | 15000 | help-all | 4/4/4 | 100.0 | 4 | 200 / 6.56 | 200 / 6.56 | 0.05 / 0.05 | 0 / 0.0 | 165.0 |
| 50 | 1 | 15000 | hybrid | 4/4/4 | 100.0 | 4 | 200 / 6.56 | 200 / 6.56 | 0.05 / 0.05 | 0 / 0.0 | 165.0 |
| 50 | 1 | 15000 | oracle | 6/6/6 | 100.0 | 6 | 300 / 9.84 | 300 / 9.84 | 0.08 / 0.08 | 0 / 0.0 | 315.0 |
| 50 | 2 | 5000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | -800 / -34.04 | 0.0 / -0.21 | 0 / 0.0 | 0.0 |
| 50 | 2 | 5000 | longer-idle | 0/0/0 | n/a | 16 | 800 / 25.4 | 0 / 0.0 | 0.21 / 0.0 | 0 / 0.0 | 6958.5 |
| 50 | 2 | 5000 | exact-help | 7/7/7 | 100.0 | 7 | 350 / 11.11 | -450 / -19.15 | 0.09 / -0.12 | 0 / 0.0 | 283.5 |
| 50 | 2 | 5000 | help-all | 14/14/14 | 100.0 | 14 | 700 / 22.22 | -100 / -4.26 | 0.18 / -0.03 | 0 / 0.0 | 600.0 |
| 50 | 2 | 5000 | hybrid | 18/17/17 | 94.44 | 17 | 850 / 26.98 | 50 / 2.13 | 0.22 / 0.01 | 1 / 150.0 | 1045.5 |
| 50 | 2 | 5000 | oracle | 38/38/38 | 100.0 | 38 | 1900 / 60.32 | 1100 / 46.81 | 0.49 / 0.29 | 0 / 0.0 | 2179.5 |
| 50 | 2 | 15000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 50 | 2 | 15000 | longer-idle | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 50 | 2 | 15000 | exact-help | 5/5/5 | 100.0 | 5 | 250 / 10.64 | 250 / 10.64 | 0.07 / 0.07 | 0 / 0.0 | 217.5 |
| 50 | 2 | 15000 | help-all | 10/10/10 | 100.0 | 10 | 500 / 21.28 | 500 / 21.28 | 0.13 / 0.13 | 0 / 0.0 | 439.5 |
| 50 | 2 | 15000 | hybrid | 10/10/10 | 100.0 | 10 | 500 / 21.28 | 500 / 21.28 | 0.13 / 0.13 | 0 / 0.0 | 439.5 |
| 50 | 2 | 15000 | oracle | 15/15/15 | 100.0 | 15 | 750 / 31.91 | 750 / 31.91 | 0.2 / 0.2 | 0 / 0.0 | 754.5 |
| 250 | 1 | 5000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | -500 / -3.28 | 0.0 / -0.13 | 0 / 0.0 | 0.0 |
| 250 | 1 | 5000 | longer-idle | 0/0/0 | n/a | 2 | 500 / 3.17 | 0 / 0.0 | 0.13 / 0.0 | 0 / 0.0 | 6424.0 |
| 250 | 1 | 5000 | exact-help | 3/3/3 | 100.0 | 3 | 750 / 4.76 | 250 / 1.64 | 0.19 / 0.06 | 0 / 0.0 | 244.0 |
| 250 | 1 | 5000 | help-all | 9/9/9 | 100.0 | 9 | 2250 / 14.29 | 1750 / 11.48 | 0.57 / 0.44 | 0 / 0.0 | 876.0 |
| 250 | 1 | 5000 | hybrid | 12/12/12 | 100.0 | 12 | 3000 / 19.05 | 2500 / 16.39 | 0.76 / 0.63 | 0 / 0.0 | 1616.0 |
| 250 | 1 | 5000 | oracle | 16/16/16 | 100.0 | 16 | 4000 / 25.4 | 3500 / 22.95 | 1.01 / 0.88 | 0 / 0.0 | 2280.0 |
| 250 | 1 | 15000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 250 | 1 | 15000 | longer-idle | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 250 | 1 | 15000 | exact-help | 1/1/1 | 100.0 | 1 | 250 / 1.64 | 250 / 1.64 | 0.06 / 0.06 | 0 / 0.0 | 100.0 |
| 250 | 1 | 15000 | help-all | 4/4/4 | 100.0 | 4 | 1000 / 6.56 | 1000 / 6.56 | 0.25 / 0.25 | 0 / 0.0 | 376.0 |
| 250 | 1 | 15000 | hybrid | 4/4/4 | 100.0 | 4 | 1000 / 6.56 | 1000 / 6.56 | 0.25 / 0.25 | 0 / 0.0 | 376.0 |
| 250 | 1 | 15000 | oracle | 6/6/6 | 100.0 | 6 | 1500 / 9.84 | 1500 / 9.84 | 0.38 / 0.38 | 0 / 0.0 | 744.0 |
| 250 | 2 | 5000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | -4000 / -34.04 | 0.0 / -1.02 | 0 / 0.0 | 0.0 |
| 250 | 2 | 5000 | longer-idle | 0/0/0 | n/a | 16 | 4000 / 25.4 | 0 / 0.0 | 1.01 / 0.0 | 0 / 0.0 | 18616.0 |
| 250 | 2 | 5000 | exact-help | 7/7/7 | 100.0 | 7 | 1750 / 11.11 | -2250 / -19.15 | 0.44 / -0.57 | 0 / 0.0 | 644.0 |
| 250 | 2 | 5000 | help-all | 14/14/14 | 100.0 | 14 | 3500 / 22.22 | -500 / -4.26 | 0.88 / -0.13 | 0 / 0.0 | 1376.0 |
| 250 | 2 | 5000 | hybrid | 18/17/17 | 94.44 | 17 | 4250 / 26.98 | 250 / 2.13 | 1.07 / 0.06 | 1 / 400.0 | 2516.0 |
| 250 | 2 | 5000 | oracle | 38/38/38 | 100.0 | 38 | 9500 / 60.32 | 5500 / 46.81 | 2.4 / 1.4 | 0 / 0.0 | 5156.0 |
| 250 | 2 | 15000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 250 | 2 | 15000 | longer-idle | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 250 | 2 | 15000 | exact-help | 5/5/5 | 100.0 | 5 | 1250 / 10.64 | 1250 / 10.64 | 0.32 / 0.32 | 0 / 0.0 | 468.0 |
| 250 | 2 | 15000 | help-all | 10/10/10 | 100.0 | 10 | 2500 / 21.28 | 2500 / 21.28 | 0.64 / 0.64 | 0 / 0.0 | 964.0 |
| 250 | 2 | 15000 | hybrid | 10/10/10 | 100.0 | 10 | 2500 / 21.28 | 2500 / 21.28 | 0.64 / 0.64 | 0 / 0.0 | 964.0 |
| 250 | 2 | 15000 | oracle | 15/15/15 | 100.0 | 15 | 3750 / 31.91 | 3750 / 31.91 | 0.96 / 0.96 | 0 / 0.0 | 1676.0 |
| 800 | 1 | 5000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | -1600 / -3.28 | 0.0 / -0.37 | 0 / 0.0 | 0.0 |
| 800 | 1 | 5000 | longer-idle | 0/0/0 | n/a | 2 | 1600 / 3.17 | 0 / 0.0 | 0.37 / 0.0 | 0 / 0.0 | 11880.0 |
| 800 | 1 | 5000 | exact-help | 3/3/3 | 100.0 | 3 | 2400 / 4.76 | 800 / 1.64 | 0.56 / 0.19 | 0 / 0.0 | 210.0 |
| 800 | 1 | 5000 | help-all | 9/9/9 | 100.0 | 9 | 7200 / 14.29 | 5600 / 11.48 | 1.67 / 1.3 | 0 / 0.0 | 900.0 |
| 800 | 1 | 5000 | hybrid | 12/12/12 | 100.0 | 12 | 9600 / 19.05 | 8000 / 16.39 | 2.23 / 1.86 | 0 / 0.0 | 2040.0 |
| 800 | 1 | 5000 | oracle | 16/16/16 | 100.0 | 16 | 12800 / 25.4 | 11200 / 22.95 | 2.97 / 2.61 | 0 / 0.0 | 2955.0 |
| 800 | 1 | 15000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 800 | 1 | 15000 | longer-idle | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 800 | 1 | 15000 | exact-help | 1/1/1 | 100.0 | 1 | 800 / 1.64 | 800 / 1.64 | 0.19 / 0.19 | 0 / 0.0 | 105.0 |
| 800 | 1 | 15000 | help-all | 4/4/4 | 100.0 | 4 | 3200 / 6.56 | 3200 / 6.56 | 0.75 / 0.75 | 0 / 0.0 | 375.0 |
| 800 | 1 | 15000 | hybrid | 4/4/4 | 100.0 | 4 | 3200 / 6.56 | 3200 / 6.56 | 0.75 / 0.75 | 0 / 0.0 | 375.0 |
| 800 | 1 | 15000 | oracle | 6/6/6 | 100.0 | 6 | 4800 / 9.84 | 4800 / 9.84 | 1.12 / 1.12 | 0 / 0.0 | 900.0 |
| 800 | 2 | 5000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | -12800 / -34.04 | 0.0 / -3.06 | 0 / 0.0 | 0.0 |
| 800 | 2 | 5000 | longer-idle | 0/0/0 | n/a | 16 | 12800 / 25.4 | 0 / 0.0 | 2.97 / 0.0 | 0 / 0.0 | 35505.0 |
| 800 | 2 | 5000 | exact-help | 7/7/7 | 100.0 | 7 | 5600 / 11.11 | -7200 / -19.15 | 1.3 / -1.72 | 0 / 0.0 | 630.0 |
| 800 | 2 | 5000 | help-all | 14/14/14 | 100.0 | 14 | 11200 / 22.22 | -1600 / -4.26 | 2.6 / -0.38 | 0 / 0.0 | 1425.0 |
| 800 | 2 | 5000 | hybrid | 18/17/17 | 94.44 | 17 | 13600 / 26.98 | 800 / 2.13 | 3.15 / 0.19 | 1 / 750.0 | 3315.0 |
| 800 | 2 | 5000 | oracle | 39/39/39 | 100.0 | 39 | 31200 / 61.9 | 18400 / 48.94 | 7.24 / 4.4 | 0 / 0.0 | 6360.0 |
| 800 | 2 | 15000 | lazy | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 800 | 2 | 15000 | longer-idle | 0/0/0 | n/a | 0 | 0 / 0.0 | 0 / 0.0 | 0.0 / 0.0 | 0 / 0.0 | 0.0 |
| 800 | 2 | 15000 | exact-help | 5/5/5 | 100.0 | 5 | 4000 / 10.64 | 4000 / 10.64 | 0.96 / 0.96 | 0 / 0.0 | 300.0 |
| 800 | 2 | 15000 | help-all | 10/10/10 | 100.0 | 10 | 8000 / 21.28 | 8000 / 21.28 | 1.91 / 1.91 | 0 / 0.0 | 735.0 |
| 800 | 2 | 15000 | hybrid | 10/10/10 | 100.0 | 10 | 8000 / 21.28 | 8000 / 21.28 | 1.91 / 1.91 | 0 / 0.0 | 735.0 |
| 800 | 2 | 15000 | oracle | 15/15/15 | 100.0 | 15 | 12000 / 31.91 | 12000 / 31.91 | 2.87 / 2.87 | 0 / 0.0 | 1410.0 |

</details>

### C. Windows process measurements

Each profile and lead time used five alternating lazy/overlap pairs. Lazy waits for demand before spawning. Overlap starts one hidden Node child at the start of the same think interval. A background thread checks identity, initialization, notification and the listed schema. Only demand releases the single `tools/call`. Timing includes synchronous stub event logging. The example checks the returned echo, exact event sequence, EOF and exit status. All 60 calls succeeded and all 60 children exited. The six unrelated Node PIDs present before the final run were unchanged afterward.

Values are medians [minimum, maximum] for five samples per cell. Handshake starts before spawn and ends after schema validation. Warm call measures just the exchange. Blocked includes any remaining startup and thread wakeup. Wall includes the simulated lead through the verified response. Working set and private bytes come from `GetProcessMemoryInfo` immediately after the call. The delay and extra allocation are inputs to the stub, separate from the cost assumptions in B.

| Delay / extra MiB | Lead ms | Mode | Handshake ms | Warm call ms | Blocked ms | Wall ms | Working MiB | Private MiB |
|---|---|---|---|---|---|---|---|---|
| 0 / 0 | 100 | lazy | 55.04 [47.01, 58.62] | 0.33 [0.31, 0.39] | 55.37 [47.32, 59.01] | 155.52 [147.62, 159.52] | 48.99 [48.95, 49.07] | 20.35 [19.84, 20.41] |
| 0 / 0 | 100 | overlap | 52.79 [51.08, 53.76] | 0.39 [0.35, 0.76] | 0.41 [0.36, 0.78] | 100.63 [100.51, 100.90] | 48.99 [48.96, 49.00] | 19.98 [19.82, 20.35] |
| 0 / 0 | 500 | lazy | 58.95 [57.70, 60.24] | 0.34 [0.31, 0.40] | 59.26 [58.10, 60.61] | 559.60 [558.24, 560.98] | 48.96 [48.93, 49.10] | 20.36 [20.09, 20.53] |
| 0 / 0 | 500 | overlap | 52.44 [51.76, 53.24] | 0.85 [0.54, 0.89] | 0.86 [0.55, 0.91] | 501.04 [500.85, 501.06] | 48.98 [48.92, 49.06] | 20.50 [19.82, 20.62] |
| 30 / 15 | 100 | lazy | 84.87 [75.46, 90.72] | 0.36 [0.31, 0.36] | 85.18 [75.83, 91.08] | 185.25 [176.00, 191.44] | 64.02 [63.95, 64.11] | 35.38 [34.98, 35.66] |
| 30 / 15 | 100 | overlap | 84.36 [82.75, 85.85] | 0.40 [0.38, 0.66] | 0.41 [0.39, 0.68] | 100.57 [100.44, 101.12] | 63.98 [63.97, 64.17] | 35.23 [34.92, 35.44] |
| 30 / 15 | 500 | lazy | 85.32 [81.29, 91.86] | 0.38 [0.31, 0.40] | 85.70 [81.68, 92.18] | 585.81 [581.80, 592.57] | 64.00 [63.93, 64.02] | 35.12 [34.88, 35.18] |
| 30 / 15 | 500 | overlap | 82.35 [81.55, 85.17] | 0.60 [0.51, 0.77] | 0.62 [0.53, 0.80] | 500.95 [500.69, 501.16] | 64.02 [63.93, 64.15] | 35.30 [34.96, 35.45] |
| 350 / 60 | 100 | lazy | 402.95 [399.43, 413.79] | 0.35 [0.33, 0.37] | 403.30 [399.80, 414.12] | 503.38 [500.01, 514.52] | 109.21 [109.17, 109.42] | 80.50 [80.31, 80.82] |
| 350 / 60 | 100 | overlap | 406.86 [405.09, 603.98] | 0.42 [0.35, 0.68] | 307.08 [305.36, 504.09] | 407.27 [405.76, 604.49] | 109.18 [109.12, 109.30] | 80.50 [80.01, 80.57] |
| 350 / 60 | 500 | lazy | 412.95 [400.95, 413.81] | 0.34 [0.32, 0.41] | 413.27 [401.29, 414.23] | 913.37 [901.66, 914.42] | 109.14 [109.10, 109.25] | 80.25 [79.98, 80.66] |
| 350 / 60 | 500 | overlap | 405.50 [404.18, 410.46] | 0.57 [0.55, 0.70] | 0.59 [0.57, 0.71] | 500.88 [500.63, 501.06] | 109.15 [109.11, 109.21] | 80.66 [79.98, 80.68] |

For the slow stub, a 500 ms lead reduced median blocked time from 413.27 to 0.59 ms. A 100 ms lead left 307.08 ms of median wait. One handshake took 603.98 ms and lost 104.29 ms against its paired lazy run. The other four pairs saved 91.61 to 107.05 ms. The shorter lead is sensitive to startup jitter. Even the zero-delay stub spent tens of milliseconds starting Node. The warm exchange stayed below 1 ms. The stub profiles peaked at 20.62, 35.67 and 80.82 MiB of commit respectively. Background dispatch itself took 4.12 ms [3.50, 5.46] across 30 launches.

The experiment exercised a standalone stub with `CREATE_NO_WINDOW`. It did not measure production help-reply overhead, console reuse, integration with delivery and cancellation, or real package-manager startup. Memory-time figures in B are modeled. The process samples in C are snapshots. No arbitrary server, Gateway action or approval command ran. Production safety and field opportunity rates remain untested.

## 7. Phase 3 Prototype & End-to-End Benchmark Results

**Keep lazy startup for 1.0.** The opt-in prototype hides most of a slow launch when help identifies the next server and a slot is free. The broader Phase 2 replay still misses the 25% target against tuned retention. This branch implements the experiment requested after that decision.

### What the flag does

Use `--speculative-prewarm` with `rpc` or compact `mcp`. Without it, help only reads cached data. Full MCP has no compact help tool. A successful exact lookup can select a tool or a cached Gateway action. A nonblank query uses the Phase 2 winner and tie rule. The proxy flushes the reply before it checks launch paths and starts a process. Those checks and the spawn still run on the session thread and can delay the next frame.

One unclaimed client can use a free slot. The background request checks identity and allowed schemas through initialization and `tools/list`. It skips Gateway indexing, extras, and tool calls. A real request claims that client through the usual delivery channel. If the handshake fails, speculation stops for that alias for the session. Demand can start a fresh client because the real request has yet to be sent.

The handshake deadline is the smallest of the server timeout, idle interval, and five seconds. After success, the unclaimed idle limit is the smaller of the idle interval and five seconds. Claim restores the configured idle interval. An idle interval of zero disables warming. Demand can cancel an unclaimed client before evicting a claimed one. Speculative launches skip Windows console reuse.

### Reproduce the measurements

Run from this checkout on Windows with Node on PATH. The measurements used Windows 11 on Tylers_PC, Cargo 1.100.1 and Node 24.20.0.

```powershell
cargo build --release --locked -j 2 --bin bloody-tools --example prewarm_bench
& '.\target\release\examples\prewarm_bench.exe' (Get-Command node.exe).Source
```

Each row summarizes five fresh proxy sessions, alternating off then on for each pair. Values are medians with [minimum, maximum]. The first column gives the Node stub's injected delay in ms and allocation in MiB. The lead is the requested wait in ms after the help reply. The benchmark checks the log and job counters before sending demand. It times each call from writing the request through reading its reply line. Wall time includes proxy startup, initialization, listing, lead time, calls and exit after EOF. Catalog construction runs outside the timer. Peak commit covers the Windows job containing the proxy and descendants.

| delay / MiB | lead | flag | help ms | blocked ms | wall ms | peak commit MiB |
|---|---|---|---|---|---|---|
| 0 / 0 | 100 | off | 0.052 [0.044, 0.069] | 79.931 [69.127, 84.468] | 252.190 [239.901, 254.300] | 22.418 [22.160, 22.719] |
| 0 / 0 | 100 | on | 0.063 [0.036, 0.114] | 24.527 [23.894, 28.083] | 201.571 [197.522, 211.875] | 22.699 [22.188, 22.934] |
| 0 / 0 | 500 | off | 0.039 [0.038, 0.044] | 76.585 [68.049, 83.439] | 649.438 [646.047, 655.930] | 22.531 [22.230, 22.590] |
| 0 / 0 | 500 | on | 0.057 [0.036, 0.094] | 24.921 [23.410, 27.185] | 598.387 [595.181, 606.134] | 22.266 [22.047, 22.645] |
| 30 / 15 | 100 | off | 0.045 [0.038, 0.127] | 106.427 [103.140, 113.605] | 274.878 [273.742, 298.976] | 37.605 [37.566, 37.801] |
| 30 / 15 | 100 | on | 0.057 [0.037, 0.105] | 29.149 [26.179, 35.179] | 204.116 [198.345, 230.427] | 37.738 [37.691, 38.016] |
| 30 / 15 | 500 | off | 0.064 [0.059, 0.099] | 107.507 [102.248, 113.976] | 682.834 [674.201, 687.263] | 37.332 [37.137, 37.773] |
| 30 / 15 | 500 | on | 0.042 [0.038, 0.056] | 25.620 [23.363, 27.917] | 603.205 [598.528, 619.834] | 37.562 [37.195, 37.711] |
| 350 / 60 | 100 | off | 0.042 [0.039, 0.061] | 432.647 [428.702, 451.425] | 616.360 [606.983, 641.968] | 82.711 [82.516, 82.734] |
| 350 / 60 | 100 | on | 0.054 [0.042, 0.060] | 334.135 [324.717, 334.726] | 517.139 [503.286, 535.758] | 82.770 [82.453, 82.996] |
| 350 / 60 | 500 | off | 0.071 [0.035, 0.090] | 432.933 [423.749, 436.573] | 1010.655 [1000.380, 1037.842] | 82.703 [82.277, 82.910] |
| 350 / 60 | 500 | on | 0.056 [0.039, 0.074] | 28.581 [24.444, 39.005] | 605.095 [601.888, 711.983] | 82.867 [82.836, 82.969] |
| replay | 500 | off | 0.293 [0.260, 0.403] | 1305.181 [1286.031, 1319.594] | 2900.796 [2884.488, 2916.332] | 83.133 [82.988, 83.211] |
| replay | 500 | on | 0.292 [0.255, 0.383] | 904.763 [891.393, 909.954] | 2490.926 [2481.442, 2507.322] | 83.117 [82.895, 83.430] |

The replay uses the 350 ms / 60 MiB profile and one slot. It runs three groups of native operation, help, then demand. The groups are grep and a Warden query, read and a memory name lookup, then grep and a Warden query again. Each group uses a 500 ms lead. The table sums help and backend wait separately within each session. This is a short synthetic coding session. The two aliases run the local stub.

### Interpretation and limits

- With a 500 ms lead, the slow profile saved 404.352 ms of median blocked time. With 100 ms it saved 98.512 ms. A shorter lead leaves the rest of the handshake on the call path.
- In five alternating Windows release pairs with prewarming on (350 ms / 60 MiB stub, 500 ms lead), median blocked time was 33.938 ms (33.006–46.594) with default checks and 0.688 ms (0.558–0.961) with `--trust-workspace-programs`. The 33.250 ms gap identifies the on-demand `check_server_roots` launch-path checks as the dominant cost behind the earlier 24–28 ms warm-call floor, though the cost varied between runs.
- Across the six single-call cases, all median help latencies were below 0.08 ms. The largest increase was 0.018 ms. Five pairs cannot rule out small changes or tail regressions.
- The replay could overlap only the first launch. The claimed server occupied the slot at each later lookup. Median backend wait fell 30.68% and median wall time fell 14.13%. All lookups deliberately targeted the next call. This favorable trace cannot establish the field hit rate.
- The highest measured tree peak was 83.430 MiB. Warming starts memory use earlier. Similar peaks leave the incremental MiB-seconds target unverified. Package-manager startup, console reuse on prepared bundles, unused predictions in real sessions and resource contention remain open risks.

### Verification

All 70 sessions returned the expected replies. The event logs recorded 90 demanded calls, 90 launches and 90 stops, with zero speculative calls. Every measured job reached zero active processes after EOF. The benchmark never stopped unrelated Node processes.

The backend tests exercise disabled and idle-zero sessions, ambiguous lookups, cached shortcuts, root checks, in-flight claims, idle expiry, non-eviction, cancellation, exclusive disconnect and EOF. Identity and schema errors disable further speculation. A timed-out warmup falls back to a fresh client. A lost reply after actual delivery returns `outcome_unknown` without replay.

Formatting, Clippy with warnings denied, and the release build passed. The full suite passed with normal Windows path access and process-local `TEMP` and `TMP` pointing to `target/phase3-temp` in the worktree. Cargo reported 162 passing tests and two ignored, plus successful serial backend, setup and switch executables. The default Windows temp directory reproduced a control-file access descriptor failure on both `fadecf8` and the prototype. With worktree-local temp files, two short-path tests failed under sandbox restrictions and passed with normal path access. No test or access control was relaxed.
