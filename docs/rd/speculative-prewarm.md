# Speculative Pre-Warming for Bloody Tools (1.0 R&D Track)

- **Branch:** `rd/speculative-prewarm` (base `3dd6093`)
- **Status:** Phase 1 — Design & Evaluation Plan (pending Astra cross-check and Phase 2 spike numbers)
- **Feature flag:** `--speculative-prewarm` (OFF by default)

## 1. Goal and Project Compass

Bloody Tools cuts idle MCP memory from ~260–332 MiB (two direct `npx` Node servers) down to ~2.04 MiB by answering `tools/list` from a cached catalog and spawning backend servers lazily on demand (`docs/performance.md`). The cost of lazy start is cold-start latency on the first call to a server and after idle expiry or LRU eviction:

- **Native Blood tools (`memory`, `thinking`, `time`):** ~0.9–5 ms ready time.
- **Prepared Node 26 single-file bundles + compile cache:** ~47–51 ms switch median on Windows 11.
- **Unbundled Node / `npx` / Python MCP servers:** ~85–970 ms first-call / switch median.

**Goal:** Watch the agent's recent tool calls (and any non-breaking conversation/metadata signal available to the stdio proxy) to predict the next 1–3 likely tools/servers and start/warm those MCP servers *during the LLM's think time* before they are called — turning cold-start latency into a bounded caching problem.

### Skill Eval (`project-compass`)

- **Why:** Speculative pre-warming introduces an explicit trade-off between tool-call latency and RAM/process churn on tight-memory hosts (~4 GiB free on `Tylers_PC`). Shipping it without proving it beats simpler config tuning (`max_live`, `idle_ms`) would dilute Bloody Tools' core value proposition.
- **What:** Establish explicit principles, measurable pass/fail thresholds, baseline alternatives (including non-speculative tuning), and a controlled empirical spike before committing to a prototype or 1.0 ship recommendation.

### Design Principles

1. **Zero approval prompts in normal use (Hard Rule):** Prefer static capability checks (`check_server_roots`, explicit catalog allowlists, read-only `initialize` + `tools/list` warmup) over interactive prompts or speculative tool execution. **Never** speculatively execute `tools/call`, `prompts/get`, or `resources/read`. *Exception:* none.
2. **Preserve idle-zero memory:** Prefer starting zero backends on `initialize` and `tools/list` over eager session prewarming, because Bloody Tools' defining benefit is ~2 MiB idle RAM. *Exception:* none.
3. **Opt-in and strictly bounded:** Prefer a feature flag OFF by default (`--speculative-prewarm`) with hard slot, TTL, and error-backoff caps over always-on background spawning.
4. **Beat the simplest alternative:** Prefer shipping speculative prewarming in 1.0 only if it delivers meaningful latency savings over simply tuning `max_live` and `idle_ms`, at acceptable wasted RAM-seconds.

### Project Goals and Guardrails

Intended user: an AI coding agent (Claude Code, Codex, T3 Code) running through `bloody-tools mcp` or `bloody-tools rpc` against 2–8 configured MCP servers on a developer workstation with limited free RAM.

| Metric | Baseline (Today) | Proposed Target (Unapproved) | Measurement Method | Guardrail |
| --- | --- | --- | --- | --- |
| 64-question server prediction accuracy | 0% (no predictor) | Precision@1 >= 85% on backend queries; Recall@3 >= 90% | Offline replay of 64-question set (`tests/search/` + `c14bf1b` backend set) against `discovery::Index` | False-positive prewarm rate <= 5% on native + out-of-scope queries |
| Session prewarm hit rate | N/A | >= 60% of speculative launches claimed by a real call before expiry/eviction | Multi-turn Claude Code / Codex trace replay (compact + `--full` modes) | Never evict a hot actively-used server on low-confidence guesses |
| Cold-start latency saved on hits | 0 ms | >= 70% cold-start reduction when LLM think time >= server boot time | Paired release-binary benchmark (5+ interleaved runs, real OS processes) | 0 regressions on `--speculative-prewarm` OFF path |
| Wasted RAM & idle footprint | 2.04 MiB idle; 0 wasted speculative MiB | Peak live servers <= `max_live`; <= 1 speculative server active by default | Windows process/job memory + MiB-seconds of unclaimed warm time | 0 servers started on `tools/list`; all processes exit after idle/EOF |
| Safety / UX | 0 approval prompts | 0 approval prompts; 0 speculative tool calls; 0 workspace escapes | Unit + integration tests (`tests/backends.rs`, `tests/sessions.rs`) | Hard fail on any prompt, speculative execution, or boundary bypass |

**No-ship criteria (what justifies doing nothing for 1.0):**

- Prewarm hit rate < 50% or wasted RAM-seconds outweighs user-visible latency saved on realistic sessions.
- Simply increasing `max_live` (e.g., 2) and `idle_ms` (e.g., 15,000 ms) captures >= 80% of the latency savings in `--full` MCP sessions with zero misprediction waste.
- End-to-end latency savings on prepared Node bundles (~47 ms) are lost in the noise of 2–8 s LLM turns, making the feature worthwhile only as an opt-in power-user flag for slow `npx`/Python servers rather than a 1.0 headline default.

---

## 2. Prior Art and Honest Novelty Assessment

### Prior Art

1. **Serverless Cold-Start Pre-Warming:**
   - *Shahrad et al., "Serverless in the Wild" (USENIX ATC 2020)* characterized production Azure Functions workloads and introduced a hybrid histogram policy combining keep-alive windows with predictive pre-warming based on inter-arrival distributions. Key lesson: fixed keep-alive timers waste large amounts of memory on sparse workloads, while pre-warming right before predicted invocations cuts cold starts at lower memory cost — *if* arrival times are predictable.
   - *Roy et al., "IceBreaker" (ASPLOS 2022)* combined time-series invocation prediction with cost-aware keep-alive decisions, demonstrating that unpredictable workloads should not pay continuous keep-alive costs.
   - *Snapshot/CRIU Standby (Firecracker, Blaxel, serverless sandboxes)* reduces cold starts to <25 ms by restoring memory snapshots. This requires hypervisor/Linux-specific checkpoint infrastructure and is unavailable for portable unprivileged stdio MCP processes on Windows and macOS.
2. **MCP Lazy-Loading Proxies and Dynamic Tool Hydration (2025–2026):**
   - Open-source proxies (`voicetreelab/lazy-mcp`, `RaiAnsar/mcp-gateway`, `sarthakpranesh/mcp-lazy-proxy`, `keybrdist/opencode-lazy-loader`) and Claude Code's deferred tool search focus on reducing **prompt token bloat** (exposing meta-search tools and hydrating schemas on demand) and deferring server startup. They either keep servers running once started or pay full cold start at call time.
3. **Speculative Tool Execution for LLM Agents (2025–2026):**
   - *PASTE / "Act While Thinking: Accelerating LLM Agents via Pattern-Aware Speculative Tool Execution" (Microsoft Research, Mar 2026)*, *Optimizing Agentic LM Inference via Speculative Tool Calls (Dec 2025)*, and *Speculate with Memory / Speculative Macro Commit (2026)* speculatively **execute** read-only tools while the LLM is still generating reasoning tokens, gated by confidence/conformal thresholds and idempotency rules.

### Honest Novelty Assessment

- **Not fundamentally novel as an idea:** Predictive pre-warming of cold-starting processes is standard serverless systems engineering (Shahrad '20, IceBreaker '22), and overlapping agent tool overhead with LLM think time is actively published (PASTE '26).
- **Where Bloody Tools' version is genuinely distinct:**
  1. **Handshake-only speculation (zero speculative execution):** Unlike PASTE/sPTC, Bloody Tools never predicts arguments or executes `tools/call` speculatively. It only pre-runs OS process spawn + MCP `initialize` + `notifications/initialized` + `tools/list` schema verification (`Request::Warm`). That gives **zero side effects, zero rollback complexity, zero approval prompts**, and works equally well for destructive/write MCP tools.
  2. **Proxy-only keyhole signals in a single static binary:** Bloody Tools does not see user chat prompts or streaming LLM chain-of-thought tokens. It must predict purely from the JSON-RPC stream (`bloody_tools_help`, native tool calls, backend tool calls, optional `_meta` hints) while honoring strict RAM and workspace-containment boundaries.
- **Honest premise risk (attacking our own premise):**
  - Because the stdio proxy cannot see user text, signal quality splits sharply by MCP mode:
    - **Compact MCP mode (`bloody-tools mcp`):** Agents routinely call `bloody_tools_help({ query })` or `bloody_tools_help({ name })` before calling a backend tool or Gateway action. That gives a **direct, high-precision pre-call signal** right before a 1–4 s LLM turn!
    - **Full MCP mode (`bloody-tools mcp --full`):** The agent already received every tool schema in `tools/list` and usually calls `alias__tool` directly without calling `help`. Here, the proxy only sees the prior sequence of `tools/call` frames (e.g., `edit` -> `warden`, `gateway__tool_search` -> `gateway__tool_call`). First calls to a server in a session are fundamentally unpredictable in `--full` mode without either a client hint or repeated cross-session workflow transitions.
  - Furthermore, Bloody Tools already solved much of the cold-start problem for its own stack via native Blood replacements (~1 ms) and prepared Node bundles (~47 ms). Speculative pre-warming's largest real-world payoff is on **unbundled third-party `npx` Node and Python MCP servers (300–970 ms cold start)** — exactly the servers that also cost the most RAM (~110–180 MiB each) when a speculation misses!

---

## 3. What Signals the Proxy Can See

Inside `src/protocol.rs`, Bloody Tools processes JSON-RPC frames over stdio (`mcp` and `rpc` modes).

### Tier 1: Zero-Client-Change Signals (Work Today with Claude Code, Codex, T3 Code)

1. **Exact Help Lookup (`bloody_tools_help { name }` / RPC `help { name }`):**
   - When `name` resolves to a configured backend tool or cached Gateway action on server `alias` (e.g., `gateway__screen.record_status`, `warden__warden_delta_scan`), the agent just asked for that exact tool's schema/usage.
   - **Signal strength:** Very high (`confidence = 0.95`). Predicts `[alias]`.
2. **Search Query Lookup (`bloody_tools_help { query }` / RPC `help { query }`):**
   - `src/discovery.rs` (`Index::search`) already ranks native tools and backend tools together with BM25-like term saturation, typo correction, synonyms, and operation heuristics.
   - By exposing scores (`search_scored`), we inspect the top 1–3 ranked matches and extract unique backend aliases **only when**:
     - The top match score exceeds an absolute confidence floor (`min_score`, tuned on `tune.jsonl` and checked on `held-out.jsonl`), AND
     - If the top-1 match is a **native** tool (zero cold start) and dominates the best backend match by a clear margin, we emit **no** backend prewarm (preventing false-positive spawns on native queries like `"grep"`, `"read"`, `"hash"`), AND
     - Secondary candidates (rank 2–3) are only included when their score is within a tight ratio of top-1 (e.g., `>= 0.70 * top1_score`) and `max_prewarm` allows them.
3. **Online Tool-Call Sequence Predictor (Recent History Window):**
   - Maintain an in-memory session ring buffer of the last $W = 16$ tool events (native tool names like `native:grep`, `native:edit`, `native:git`, backend tools `alias__tool`, `prompt:alias`, `resource:alias`) and transition counts:
     - **1st-order Markov:** $P(\text{next\_server} = s \mid \text{last\_tool} = t)$ with Laplace/Dirichlet smoothing ($\alpha = 1.0$) and exponential recency decay.
     - **2nd-order bigram backoff:** $P(\text{next\_server} = s \mid t_{-2}, t_{-1})$ when observed $\ge 2$ times, backing off to 1st-order.
   - **Firing rule:** Only predict server $s \neq \text{current\_live\_server}$ if observation count $n \ge 2$ and smoothed probability $P(s \mid \text{ctx}) \ge \tau_{\text{seq}}$ (default `0.55`).
   - **Why zero hardcoded server priors by default:** Hardcoding `edit -> warden` would bake repo-specific assumptions into a general proxy and mispredict for users who don't use Warden or who use a different alias. Online learning adapts automatically to any catalog and any agent workflow within 2 cycles — and we will compare zero-prior online learning vs generic workflow priors explicitly in the Phase 2 spike.

### Tier 2: Optional Non-Breaking Client Signal (Future / Orchestrator Hook)

- MCP JSON-RPC `params` permits a standard `_meta` object. If a cooperating host (such as T3 Code) attaches `params._meta.bloody_tools_prewarm_hint` (a short query string or alias list), the proxy can feed it through the exact same gated predictor without changing any MCP method signature or breaking any standard client. Not required for Tier 1.

---

## 4. Architecture and Lifecycle Design

### 4.1 What "Warming" Means (Handshake-Only)

Today in `src/backends/client.rs` and `src/backends/wire.rs`:

1. `Client::start` spawns the child process + `"bloody-tools-mcp"` worker thread, which immediately blocks on `rx.recv()`.
2. Only when the first `Request::Call` arrives does `Peer::execute` run `self.discover(&mut budget)` (`initialize` -> `notifications/initialized` -> `tools/list` + schema validation).

With speculative pre-warming:

1. Add a **warm startup mode** to `Client` (`Client::start_warm(server, root, previous, warm_ttl)`):
   - Spawns the child process with the exact same `Managed::spawn`, hidden console, `INHERITED`/`pass_env`, and `check_server_roots` static checks as a normal call.
   - The worker thread immediately runs `peer.warm()` (`peer.discover(&mut budget)`) **asynchronously in the background** — the main `protocol::serve` loop does NOT wait for it and returns immediately to reading `stdin` after flushing the current JSON-RPC reply!
2. **Channel & In-Flight Handoff (`Delivery` safety):**
   - Use a bounded `sync_channel::<Job>(1)` so `Client::request` does not block waiting for `peer.warm()` before handing off the job, and `reply_rx.recv_timeout(self.timeout)` enforces the exact `timeout_ms` deadline across any remaining warm time + the call itself.
   - If `peer.warm()` fails (crash, timeout, `catalog_changed`, `backend_identity`):
     - The worker thread exits cleanly WITHOUT executing any queued `Job`, returning a typed `WarmFailed(request)` sentinel if a real call arrived mid-warm.
     - `Client::request` maps `WarmFailed(request)` or disconnected channel to `Delivery::Undelivered(request)` — **never** `outcome_unknown`!
     - `Backends::deliver` falls through to its existing foreground `Client::start` path and surfaces the real error directly on the user's call.
     - The failed alias is added to a session `prewarm_disabled` set (circuit breaker) so Bloody Tools never repeatedly spawns a broken backend.
3. **Speculative TTL & Claim Transition:**
   - A newly prewarmed server enters `live` tagged `speculative: true` with an initial idle timeout `warm_ttl = max(prewarm_ttl_ms, server.idle_ms)` (or capped cleanly, e.g. default `10_000 ms` so a 2–8 s LLM think turn does not outlive the prewarmed server — tested as a parameter in Phase 2!).
   - Wait: on `idle_ms == 0`, the server is **never** prewarmed (honors explicit fresh-process-per-call setting).
   - Once a real `Call` / `Prompt` / `Read` claims the prewarmed server, it transitions to normal `speculative: false` and reverts to the server's configured `server.idle_ms` timer on subsequent idle periods!
4. **Latency-Aware Gating (Self-Calibration):**
   - Record each server's observed `discover_ms` (from either foreground or speculative startup).
   - If a server's measured startup latency is below `min_cold_ms` (default `20 ms`, e.g., native Blood servers at 1–5 ms), skip future speculative prewarms for that server.
5. **Slot / RAM Budgeting:**
   - Strictly respect `max_live`: never exceed `max_live` live backend processes simultaneously.
   - Separate `max_prewarm` cap (default `1`, max `3`, clamped to `max_live`): at most `max_prewarm` unclaimed speculative servers may exist at once.
   - **Eviction rule:**
     - If `live` has a stopped entry, reap it first.
     - If `live.len() < max_live`, start the speculative server in the free slot.
     - If `live.len() == max_live`:
       - Never evict a non-speculative (actively used) server for a low-confidence sequence/search guess.
       - Optionally evict only another *unclaimed speculative* server (if the new candidate has higher confidence) — or, for `max_live == 1`, compare in Phase 2 whether explicit `help(name)` should evict a hot server vs stay strictly non-evicting.
6. **Zero Side-Effects & Static Safety Invariants:**
   - Prewarming is gated by `self.policy`: `check_server_roots(...)` runs before every speculative launch, identical to `deliver()`.
   - Prewarming never triggers on `initialize`, `tools/list`, `prompts/list`, or `resources/list` (preserves 0-backend idle state).
   - Prewarming never prompts the user, never executes a tool, and never retries a delivered call.

### 4.2 CLI / Configuration Surface (Off by Default)

- CLI flag on `mcp` and `rpc` sessions: `--speculative-prewarm` (default `false`).
- Optional tuning / observability (kept minimal, only active when `--speculative-prewarm` is enabled):
  - `--prewarm-ttl-ms N` (default `10000`, range `500..=60000`): how long an unclaimed prewarmed server waits for the predicted call before exiting.
  - `--prewarm-max N` (default `1`, range `1..=3`): max simultaneous unclaimed speculative servers (clamped to `max_live`).
  - `--prewarm-stats FILE` (optional JSONL/summary output for benchmarking and diagnostics, or stderr summary on clean EOF only when explicitly requested).
- No changes to `install.sh`, `install.ps1`, `scripts/package.py`, or default catalog schema (existing catalogs work untouched).

---

## 5. Phase 2 Feasibility Spike & Benchmark Plan

Before implementing the full prototype, Phase 2 answers four empirical questions with real measurements on this Windows 11 host (`Tylers_PC`, ~4 GiB free RAM, `-j 2`, `--test-threads=2`):

1. **64-Question Accuracy Set (`tests/search/` + `c14bf1b`):**
   - Assemble a self-contained 64-question set (40 backend tool queries across `gateway`, `warden`, `memory`, `everything` from commit `c14bf1b`, plus 18 native Bloody Tools queries and 6 out-of-scope negative queries from `tests/search/{tune,held-out}.jsonl`).
   - Measure `discovery::Index` top-1 / top-3 server precision, recall, and false-positive rate across confidence/margin thresholds.
2. **Realistic Multi-Turn Trace Simulation + Live Process Replay:**
   - Build a reproducible suite of 6 Claude Code / Codex-style session traces (covering compact mode with `help`, `--full` mode without `help`, Gateway desktop chains, alternating `gateway`/`warden`/`memory`, native-heavy coding, and long 6–12 s LLM think pauses).
   - Compare 4 policies head-to-head:
     1. `lazy` (`max_live=1` and `max_live=2`, `idle_ms=5000`) — today's baseline
     2. `longer-idle` (`max_live=2, idle_ms=15000`) — simplest non-speculative alternative
     3. `help-only` — prewarm only on `bloody_tools_help` name/query signals
     4. `hybrid` — help signals + online Markov transition predictor
3. **Real Cold-Start & Memory Measurements (Windows 11 x64):**
   - Measure real OS process cold-start latency and private/working-set RAM across three backend profiles:
     - Fast native Rust peer (~5–15 ms, ~2–4 MiB) — validates latency-aware skip!
     - Prepared-Node-like server (real `node.exe` v24.20.0 minimal MCP server, ~50–100 ms, ~25–35 MiB)
     - Heavy `npx`/Python-like server (real `node.exe` with realistic 350–800 ms module-load startup & ~50–150 MiB footprint)
   - Alternate runs (`A, B, A, B`, >= 5 paired trials per profile), check zero errors, verify every request actually executed on the backend, and report medians, ranges, and limiters per `benchmark-checklist`.

---

## 6. Open Questions for Astra Cross-Check

1. **Eviction when `max_live == 1`:** Should an explicit `bloody_tools_help({ name: "b__tool" })` evict currently-live server `a` to prewarm `b`, or should prewarming strictly wait for a free slot (requiring `max_live >= 2` for cross-server prewarming)?
2. **TTL vs `server.idle_ms`:** Should a speculative prewarm respect `min(prewarm_ttl_ms, server.idle_ms)` (strictly honoring the manifest's `idle_ms` ceiling), or allow `prewarm_ttl_ms` (e.g. 10 s) to exceed default 5 s `idle_ms` so it survives a 6 s LLM think turn?
3. **Channel & `outcome_unknown` race:** Does `enum Reply { Delivered(Result<Value>), WarmFailed(Request) }` on the worker reply channel cleanly close every race between background `peer.warm()` failure and an arriving `Request::Call` without ever falsely setting `outcome_unknown`?
4. **64-question set scope:** Are there any subtle biases in using `c14bf1b`'s 40 backend queries + 24 native/negative queries as the 64-question proxy for `bloody_tools_help` prewarm accuracy, and what additional adversarial cases (e.g. ambiguous queries matching both native and backend) should we include?
