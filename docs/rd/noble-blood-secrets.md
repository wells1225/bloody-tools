# Noble Blood secrets design for Bloody Tools 1.0 R&D

Status: **HOLD. Steps 1 and 2 are complete. Steps 3 and 4 are held pending independent audit and owner clearance.**

- Branch: `rd/noble-blood-secrets` (branched from `rd/verified-tool-plans` at `197bad6`)
- Proposed gating (not implemented): compile-time feature (off by default) plus runtime flag `--experimental-plan-secrets` (off by default, requires `--experimental-plans`)
- Evaluated library: Noble Blood `v0.5.0` (`https://noble-blood.wgw.lol`, `github:tunnckoCoreHQ/noble-blood@v0.5.0`, commit `9def84140cd1d2f69bdbb03e29bf434481884b6e`), currently **unverified**
- Lead: Gemini Neon
- Independent cross-check: Codex Astra (`codex/gpt-6.3-astra`, read-only audit of inventory and design against `197bad6`)

> [!WARNING]
> **Noble Blood `v0.5.0` is unverified.** A separate Codex Astra thread (*"Audit Noble Blood v0.5 for sharp edges"*, output `AUDIT-bloody-tools.md`) is auditing Noble Blood `v0.5.0` now. Until that audit finishes and Tyler clears Noble Blood, this repository adds zero Noble Blood dependencies, runs zero `blood pkg add` commands for it, and contains zero prototype code that uses it.
>
> **Pre-hold disclosure.** Before the hold arrived, we inspected public GitHub metadata and source files for `tunnckoCoreHQ/noble-blood@v0.5.0` and ran two isolated probes in `$env:TEMP` against the host `blood 0.0.23` binary (`C:\Users\1225w\.blood\bin\blood.exe`). We deleted those temporary directories immediately. The repository working tree has zero Noble Blood files or dependencies. Section 3 records those observations only as pre-hold compatibility notes, not as an audit or clearance.

---

## 0. Project compass and skill evaluations

### Skill eval for `project-compass`

- **Why:** Integrating a pre-alpha, unaudited Blood cryptography library into Verified Tool Plans carries security, maintenance, and binary-footprint costs. We need a verified inventory of current secret handling, explicit design tradeoffs, and a clear comparison against simpler Rust options before deciding whether to run a spike or build a prototype.
- **What:**
  - Inputs: `wells1225/bloody-tools` source at `197bad6`, existing plan verifier and executor in `src/plan/`, and public `tunnckoCoreHQ/noble-blood@v0.5.0` manifests and ADRs (treated as unverified).
  - Outputs: this inventory and design document (`docs/rd/noble-blood-secrets.md`), an independent Codex Astra cross-check, and a frozen Step 3 feasibility spike protocol held until audit clearance.
  - Pass and fail checks:
    1. Zero additional human approval prompts during ordinary plan verification and execution across CLI, RPC, and MCP, including rejected plans.
    2. Complete inventory of current secret, environment, and hashing sites with exact file and line citations, marking unobservable areas `UNKNOWN`.
    3. Sound compile-time lifecycle, confidentiality, and authorization rules with explicit Go and No-Go thresholds against a Rust baseline.

### Skill eval for `blood`

- **Why:** Noble Blood claims that `SecretKey<S>` must be wiped before scope exit (`defer key.wipe()`) or compilation fails. That guarantee relies on Blood's `linear struct` checker, `defer` semantics, `needs { Crypto }` service wiring, and package manifest schema. We must separate Blood compiler checks from Noble Blood library claims and check version compatibility between installed `blood 0.0.23` and `noble-blood@v0.5.0` (`toolchain: "0.0.30"`).
- **What:** Read `noble-blood@v0.5.0` `workspace.blood`, `pkg/core/{secret_key,shared_secret,wipe,crypto,keyed}.blood`, and ADRs `0002` and `0006`, plus pre-hold isolated checks on local `blood 0.0.23`. No global toolchain or repository dependencies were modified.

### Proposed design principles (PROPOSED, pending owner approval)

1. **Prefer static compile-time capability, confidentiality, and lifecycle proof over human approval prompts** when gating plan secret operations, because interactive prompts break autonomous agent execution. Exception: operator startup flags remain the hard capability ceiling at process launch, and existing administrative confirmations in `setup` and `switch` remain unchanged.
2. **Prefer solving real current secret handling needs over speculative cryptography** when scoping 1.0, because Bloody Tools currently uses only unkeyed SHA-256 and has no application-level keyed cryptography.
3. **Prefer fail-closed static checks before step 1 over runtime scrubbing alone** when plans handle registered secrets, so a rejected plan performs zero secret reads and zero tool calls.
4. **Prefer zero-FFI pure Blood (`PureBlood`, `caps: []`) over FFI (`--allow-ffi`, AWS-LC)** during R&D feasibility evaluation, while treating unaudited pure-Blood cryptography as non-production per Noble Blood's own warning.

### Goals, guardrails, and do-nothing criteria

| Metric or criterion | Baseline (`197bad6`) | Target (if cleared) | Measurement method | Guardrail |
|---|---:|---:|---|---|
| Additional human approvals in plan verify or exec | 0 | **0** (hard pass/fail) | Code audit and CLI/RPC/MCP tests | Zero prompts on accepted and rejected plans |
| Missing-wipe plan rejection | N/A | **100% rejected before step 1** | Verifier and Blood check test matrix | Zero secret reads on rejected plans |
| Secret or decrypted-data disclosure | N/A | **100% blocked before step 1** | Confidentiality taint tests | No registered secret or `Sensitive` value in outputs, external calls, or diagnostics |
| Default build footprint (feature and flag off) | ~2 MiB static binary, 0 Noble Blood deps | **0 added bytes and 0 added deps** | `Cargo.toml`, release artifact size, default tests | Compile-time feature off by default; runtime flag off by default |
| Verify overhead | `0.47 ms` Rust / `~376 ms` Blood `0.0.23` | **< 1 ms** Rust; measure Blood `0.0.30` cold and warm | 5 alternating timed runs (median and IQR) | Non-secret plans incur zero extra latency |
| Runtime crypto and wipe overhead | N/A | Measured against equivalent Rust HMAC/Ed25519 baseline | 5 alternating timed runs | No runtime GO without measured native execution |

**What justifies doing nothing (or retaining Option C for 1.0):**
- `AUDIT-bloody-tools.md` identifies blocking sharp edges or soundness flaws in Noble Blood `v0.5.0`.
- Requiring Blood `0.0.30` and Clang 16+ makes pure-Blood execution or checking incompatible with Bloody Tools' ~2 MiB standalone distribution.
- Bloody Tools 1.0 does not establish a concrete user need for in-plan keyed cryptography beyond MCP `pass_env` forwarding and local secret buffer hygiene.

---

## 1. Step 1 inventory: secrets, environment variables, and hashing today

### 1.1 Cryptography inventory

**Bloody Tools uses unkeyed SHA-256 only, with no application-level keyed cryptography.**

- No AEAD encryption (`AES-GCM`, `ChaCha20-Poly1305`).
- No digital signatures (`Ed25519`, `ECDSA`, `RSA`, `ML-DSA`, `SLH-DSA`).
- No keyed MACs or password/key derivation (`HMAC`, `HKDF`, `Argon2id`, `scrypt`, `PBKDF2`).
- No key agreement or post-quantum KEM (`X25519`, `ECDH`, `ML-KEM`, `X-Wing`).
- No key generation, CSPRNG secret storage, or custom TLS implementation.

The only cryptographic crate in `Cargo.toml` is `sha2 = "0.10"` (`Cargo.toml:19`), used for unkeyed SHA-256 digests in five places (four production sites plus one build helper example):

| Site | Purpose | Sensitivity note |
|---|---|---|
| `src/files.rs:54-67` | Native `hash` tool for workspace file SHA-256 | Workspace files may contain sensitive data; only the digest is returned |
| `src/change.rs:8, 20, 260-267, 296-297` | Pre-write `before`/`expect` digest and post-write `after` digest for `edit` and `write` | Workspace text may contain sensitive data; digests guard optimistic locking |
| `src/backends/packed.rs:1, 49-83`; `src/backends/mod.rs:100, 132-145` | `node_bundle_sha256` integrity verification of prepared Node MCP bundles | Non-secret bundle verification |
| `src/backends/setup/switch/journal.rs:10, 87, 229-245, 416-427` | SHA-256 conflict detection on client config files and normalized `entry_after` hashes during `switch` and `switch --undo` | Hashes settings files that may hold MCP `env` API keys; stores only digests in `journal.json` |
| `examples/prepare_node.rs:44-88` | Optional developer helper computing `node_bundle_sha256` while bundling Node servers with Bun (`env_clear()`) | Build-time helper only |

### 1.2 Secrets, credentials, tokens, and environment forwarding

| # | Area | Code locations | Current behavior | Memory and confidentiality limits |
|---|---|---|---|---|
| 1 | **MCP backend `pass_env` and `Overlay` forwarding** | `src/backends/client.rs:36-83, 176-220`; `src/backends/mod.rs:96, 170-198` | Starts with `cmd.env_clear()`, copies a fixed non-secret OS allowlist (`INHERITED`), then forwards only variable names listed in `server.pass_env` from `overlay: &Overlay` (during `switch` probing) or `std::env::var_os(key)` (normal runs). | **Not wiped.** Parent process `environ` persists for the full session. `OsString` copies and child MCP environment blocks persist until freed or child exit. |
| 2 | **`Hidden(String)` and `Overlay` wrapper** | `src/backends/hidden.rs:1-21`; `src/backends/setup/switch/{places,build,journal,json_text,toml_text,guard,mod}.rs` | Wraps client settings text and per-server `env` values during `switch`. Omits `Debug`, `Display`, `Serialize`, and `Clone` to reduce accidental printing. Exposes text explicitly via `.expose()`. | **Not wiped on `Drop`.** Drops as a plain `String` with no zeroization. `Hidden::same` uses standard `==` (for config conflict checks, not constant-time crypto). |
| 3 | **Other unwiped `setup` and `switch` buffers (including `.npmrc`)** | `src/backends/setup/sources.rs:256-270`; `src/backends/setup/bundled.rs:232-285`; `src/backends/setup/switch/places.rs:158-165`; `src/backends/setup/switch/journal.rs:334-354` | `sources.rs` reads complete Claude/Codex config files into plain byte and UTF-8 buffers before parsing. `bundled.rs` enumerates `env::vars_os()` and reads user and project `.npmrc` files (which often contain npm `_authToken` secrets) into plain `String` values to detect custom npm caches. `switch` creates ordinary `String`, JSON/TOML, and cloned settings buffers alongside `Hidden`. | **Not wiped.** Zeroizing `Hidden(String)` alone does not clear these plain buffers or cloned values. |
| 4 | **`setup` and `switch` secret heuristics and output** | `src/backends/setup/launch.rs:95-160, 295-330`; `src/backends/setup/output.rs:355-390, 485-535`; `src/backends/setup/switch/build.rs:187-255, 445-466` | `launch::sensitive()` rejects MCP CLI arguments matching `-H`, `bearer `, URL `user@host`, common token prefixes (`sk-`, `ghp_`, `gho_`, `ghs_`, `github_pat_`, `glpat-`, `xoxb-`, `xoxp-`, `akia`, `aiza`, `sk_live_`, `rk_live_`, `eyj`), or sensitive flag names (`key`, `token`, `password`, `secret`, `auth`, `credential`, `cookie`, `bearer`, `pwd`). Rejects remote `env_vars` (`launch.rs:320`, `places.rs:380`). `setup` prints only env var names, not values. `switch` copies `env` tables via `Hidden` and tests the new entry with `command.env(name, value.expose())` (`build.rs:461`). | Note: `setup` (`src/backends/setup/mod.rs:731-739`) and `switch` (`src/backends/setup/switch/mod.rs:407-419`) have existing interactive administrative confirmations when changing client configs. |
| 5 | **`switch` private undo backups** | `src/backends/setup/switch/journal.rs:148-190, 334-354`; `src/change/windows.rs:108-112` | Saves pre-switch copies (`file-1`, …) of client settings files (which may contain MCP `env` API keys) inside `switch-N` directories created with `0o700` dir / `0o600` file permissions on Unix, or `change::private_dir` / `change::private_file` on Windows (DACL granting owner `OW` and current process user SID). | Stored **in plaintext on disk** (matching the original client config format), protected by OS ACLs rather than encryption. |
| 6 | **Blood data tools (`csv`, `toml`, `sort`, `array`, `fuzzy`, `yaml`, `markdown`)** | `src/blood.rs:150-170, 319-350`; `src/external.rs:30-59` | `external::isolate` runs `cmd.env_clear()`, creates a private temp directory (`0o700` on Unix), and sets only temp/home variables (plus `SystemRoot` and `WINDIR` on Windows). | **Parent env secrets are filtered out**, but workspace file bytes (and workspace filenames for `fuzzy`, `blood.rs:319-350`) are sent over stdin as payloads. |
| 7 | **Blood Browser (`browse`) and Firecrawl Blood (`scrape`)** | `src/browser.rs:14-56, 76-90, 162-168`; `src/firecrawl.rs:59-72, 115-126`; `src/catalog.rs:729, 773` | Both call `external::isolate` (`browser.rs:167`, `firecrawl.rs:123`). `validate_url` rejects URL userinfo (`@` disallowed in host). `firecrawl::run` sets `FIRECRAWL_CLOUD=off` and validates local-only `credits_used == 0` responses (`firecrawl.rs:59-72`). Tool descriptions warn *"Never send secrets."* | **Parent env secrets are filtered out**, but caller-supplied URLs and inline HTML (`browser.rs:76-90`, `firecrawl.rs:116-124`) are passed as arguments; payload confidentiality depends on the caller. |
| 8 | **Git (`git`)** | `src/git.rs:18-30, 75-95, 130-145` | Clears environment and passes `PATH`, `SystemRoot`, `WINDIR`, `TEMP`, `TMP`, `GIT_TERMINAL_PROMPT=0`, `GIT_NO_LAZY_FETCH=1`, `LC_ALL=C`, and disables system/global config for main `status`/`log`/`diff` runs. | The separate `line_endings` query (`git.rs:75-95`) forwards `HOME`, `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`, `XDG_CONFIG_HOME`, and `GIT_CONFIG_*` to read `core.(autocrlf|eol)`. No network or interactive credential prompts run. |
| 9 | **Direct CLI, RPC, and MCP backend calls** | `src/cli.rs:616-635`; `src/protocol.rs:31-45`; `src/backends/wire.rs:1-100` | Forward caller JSON arguments over stdio JSON-RPC to configured local MCP servers. | No payload scrubbing or secret tainting on backend arguments or responses. |
| 10 | **Verified Tool Plans (`src/plan/`) and Blood witness** | `src/plan/{ast,verify,exec,blood_witness}.rs` | `blood_witness.rs:94-112` calls `external::isolate` and sets `BLOOD_JOBS=1`, `BLOOD_THREADS=1`. Plan argument literals are not copied into the emitted `.blood` file. Plans have no secret capability, no confidentiality taint class, and no wiping today. | Opaque `backend:<alias>` calls can invoke servers with `pass_env` secrets. `read` can read workspace files (such as `.env`) without confidentiality tracking. |
| 11 | **Windows user SID lookup (non-secret)** | `src/change/windows.rs:63-85, 108-112` | Calls `OpenProcessToken` and `GetTokenInformation(TokenUser)` only to obtain the current process user SID for private DACLs. | OS identity handle, not a secret or auth credential. |

### 1.3 Explicitly `UNKNOWN` items

1. **Opaque external MCP server internals (`backend:<alias>`):** Once Bloody Tools forwards a `pass_env` variable or tool payload to an external MCP child process, whether that child logs it, writes it to disk, retains it in heap memory, sends it over the network, or performs crypto/TLS is **UNKNOWN**.
2. **Host and parent client secret management:** How Claude Code, Codex, T3 Code, or the shell stores, rotates, or inherits environment variables passed to Bloody Tools is **UNKNOWN** from this repository.
3. **External Blood utility internals (`bcsv`, `btoml`, `bsort`, `bjq`, `bfzf`, `bloody-tools-yaml`, `bloody-tools-markdown`, `blood-browser`, `fcb`):** Whether those separate binaries zeroize workspace file data received on stdin before exit is **UNKNOWN** from this repository.
4. **OS swap, crash dumps, and hibernation:** Whether the host OS pages Bloody Tools' heap or inherited `environ` to disk is **UNKNOWN** and unmitigated today (no `mlock` or `VirtualLock`).

---

## 2. Step 2 design: secret capabilities and compile-time wipe proof in Verified Tool Plans

### 2.1 Honest scope boundary: what this design covers and what it does not

Bloody Tools has two distinct secret domains:

1. **External MCP server tokens (`pass_env`).** Bloody Tools injects API tokens into long-lived external child processes (Node, Python, etc.) via `Command::env`. **Noble Blood's `SecretKey<S>` does not solve this domain.** Blood's compile-time `defer key.wipe()` cannot cross OS process boundaries or erase a Node.js heap or environment block.
2. **In-plan scoped cryptographic secrets (proposed 1.0 capability).** A verified plan executes a bounded local cryptographic operation (HMAC, Ed25519 signature, AEAD seal/open, or HKDF derivation) using an operator-registered secret handle. The agent never sees the raw key bytes, triggers zero additional approval prompts, and the verifier rejects any plan that omits the capability, leaks confidential output, or fails to wipe the key on every exit path before step 1 runs.

**Trust-domain boundary:** The guarantees in §2.2–§2.4 apply **strictly to operator-registered secret handles** inside plans. Workspace files (such as `.env`), inherited process environment variables, `pass_env` MCP servers, and opaque child processes remain separate trust domains outside this proof.

### 2.2 Startup authorization policy and zero-prompt boundary

**Hard pass/fail rule (scoped precisely):** Ordinary plan verification and execution across CLI, RPC, and MCP must require **zero additional human approval prompts**, including for rejected plans. Existing administrative confirmations in `bloody-tools setup` (`src/backends/setup/mod.rs:731-739`) and `bloody-tools switch` (`src/backends/setup/switch/mod.rs:407-419`) stay intact, and external client UI prompts remain outside Bloody Tools' control.

**Gating for zero default footprint:**
- **Compile-time Cargo feature:** `experimental-plan-secrets` (**OFF by default** in `Cargo.toml`) so default release binaries add zero bytes and zero dependencies.
- **Runtime startup flag:** `--experimental-plan-secrets` (**OFF by default**, requires `--experimental-plans`).

**Per-handle operator authorization policy (configured at startup, never via inline secret CLI args):**
Each handle is registered with an explicit policy tuple:
- `handle`: unique identifier matching `[a-zA-Z_][a-zA-Z0-9_]{0,63}`
- `source`: either a named environment variable (`env:VAR_NAME`) or an existing private file outside the workspace (`file:/abs/path`, verified non-symlink and `0o600` / owner-only DACL). Inline secret literals in CLI flags are forbidden.
- `alg`: fixed cryptographic algorithm (for example `hmac_sha256`, `ed25519`, `aes_256_gcm`, `chacha20_poly1305`, `hkdf_sha256`)
- `allowed_ops`: explicit subset of operations allowed on that handle (for example `[sign]`, `[hmac]`, `[aead_seal]`, `[aead_open]`, `[hkdf]`)
- `release_policy`: whether derived public outputs (`signature`, `mac`, `ciphertext`, `public_key`) may appear in `PlanResponse.output` (`allow_public_output`), while raw key bytes and `aead_open` plaintext are never releasable to `output`
- **Isolation from `pass_env`:** Startup validation rejects registering a `env:VAR_NAME` that is also listed in any configured backend server's `pass_env` (case-insensitively on Windows), preventing silent crossover between opaque MCP credentials and plan crypto keys.

### 2.3 Integration with `needs` effects, linear lifecycle, and mandatory confidentiality tracking

#### 1. `Effect` extension (`src/plan/ast.rs` and `src/plan/verify.rs`)
Extend `Effect` (only when the compile-time feature and runtime flag are enabled) with:
```text
Effect ::= Read | Blood | Write | Git | System | Net | Backend(String) | Secret(String)
```
JSON `needs` syntax: `"secret:<handle>"` (for example `"needs": ["read", "secret:release_sign"]`).

The verifier enforces the same three-tier `needs` check before step 1:
1. `inferred ⊆ declared` across all AST branches (`then`, `else`, `for_each`, `parallel`). Missing `"secret:<handle>"` fails with `capability_denied`.
2. `declared ⊆ session_policy(ws)`. Disabled flag or unregistered handle fails with `denied`.
3. Per-handle policy check: each `secret_open` and `secret_op` must match the handle's configured `alg` and `allowed_ops` before step 1.

#### 2. Linear key lifecycle (covering every normal, branch, loop, and error path)
Because `src/plan/exec.rs:162-185, 226-259` and `src/plan/expr.rs:55-63` can propagate errors at any step (deadline timeout, binding budget overflow, tool failure, expression type error, loop collection error), **an explicit final `secret_wipe` without immediate cleanup registration is unsound** and must be rejected.

Rules enforced statically before step 1:
- **Separate key environment:** Secret handles (`KeyId`) live in a dedicated `KeyEnv` separate from `Eval.env` (JSON values). `$ref` cannot address a `KeyId`.
- **Mandatory immediate cleanup registration (`defer_wipe: true`):** Every `secret_open` AND every key-deriving `secret_op` (`hkdf`, `ecdh`, `kem_decapsulate`) must register an immediate scope-bound cleanup guard upon acquisition. Raw staging buffers used to construct a key must be zeroized on every failure path (including invalid length or algorithm key validation failure).
- **Optional early explicit wipe (`secret_wipe`):** A plan may include `{ "id": "w", "op": "secret_wipe", "key": "k" }` to wipe early. Statically, `secret_wipe` transitions `k` from `Live` to `Wiped` and cancels its registered cleanup guard **exactly once**. Any subsequent `secret_op` or second `secret_wipe` on `k` fails at compile time (`linear_use_after_wipe`).
- **Missing cleanup registration rejected:** In the spike and verifier test suite, a plan with `defer_wipe: false` (or omitted) is rejected at compile time with `linear_not_consumed` whenever any fallible operation or early exit occurs between `secret_open` and `secret_wipe`, or when any path exits without wiping.
- **Scoped branch and loop ownership (not `env.extend` union):**
  - Existing `verify.rs:204-265` merges `if`/`else` bindings with `env.extend(other)`, which is invalid for linear ownership. `KeyEnv` must track scoped ownership separately:
  - **Branch-local keys** opened inside `then` or `else` must be consumed or defer-wiped before leaving that branch; they never escape into the post-`if` scope.
  - **Non-continuing branches:** If a branch terminates unconditionally with `exit_if` (or a guaranteed early exit), verify all live keys at that exit independently and join post-`if` ownership only across continuing paths.
  - **Continuing branches:** Both continuing `then` and `else` paths must end with identical `Live`/`Wiped` states for every outer key.
  - **`for_each` loops:** Outer keys may only be borrowed read-only by `secret_op` inside a loop and can never be consumed (`secret_wipe`) inside a loop (since a loop may run 0 or N times). Loop-local keys opened inside `for_each` must be wiped before each iteration ends (including on `break_if`, `exit_if`, or error). Implicit last-step collection rejects linear keys as the collected value.
  - **`parallel` blocks:** `parallel` stays restricted to `{Read, Blood}` (no `Secret` operations inside `parallel`), avoiding linear handle aliasing across worker threads.

#### 3. Mandatory confidentiality tracking (independent of `Origin` path provenance)
Existing `Origin` in `src/plan/verify.rs:21-114` tracks workspace path provenance (`Literal`, `ConfinedPath`, `Untrusted`) and intentionally collapses objects, arrays, and most expressions to `Untrusted`. Overloading `Origin` for secrecy would leak decrypted data through `$get`, `$coalesce`, objects, arrays, or string transforms.

Instead, the verifier adds an orthogonal, **mandatory** `Confidentiality` lattice (`Public < Sensitive`) alongside `Origin`:
- **Sources:**
  - `secret_op` producing authenticated public artifacts (`hmac`, `sign`, `public_key`, `aead_seal` ciphertext+nonce+tag) -> `Public` (only if the handle's `release_policy` permits it).
  - `secret_op` producing derived keys (`hkdf`, `ecdh`, `kem_decapsulate`) -> new linear `KeyId` in `KeyEnv` (never a JSON value).
  - `secret_op` producing decrypted plaintext (`aead_open`) -> unconditionally `Sensitive`.
- **Conservative propagation across every expression and step:**
  - Indexing/selectors (`$ref`), `$get`, `$coalesce`, arrays, objects, string transforms (`$concat`, `$trim`, `$lines`, `$nonblank_lines`, `$join`, `$regex_extract`, `$contains`, `$starts_with`, `$ends_with`), array transforms (`$first`, `$last`, `$slice`, `$pluck`, `$filter_eq`, `$len`, `$count`), comparisons, boolean logic, arithmetic, `for_each` (`over`, `collect`, implicit last step, `break_if`), and `if` branches propagate `Sensitive` if **any** input is `Sensitive`.
  - Branch conditions (`if.cond`, `exit_if.cond`, `break_if`) forbid `Sensitive` expressions to prevent 1-bit timing/control-flow side-channel exfiltration via early exit or branch selection.
- **Sinks (compile-time rejection before step 1):**
  - `Sensitive` values are forbidden in `plan.output`, `exit_if.output`, all `Write` (`edit`/`write`), `Net` (`browse`/`scrape`), `Git`, `System`, `Blood`, and `Backend` tool arguments.
  - Runtime error messages and verifier diagnostics must never interpolate secret bytes or `Sensitive` values.

### 2.4 Lowering to Blood (`src/plan/blood_witness.rs`) and witness fidelity

**Critical gap in the current witness emitter:** Existing `src/plan/blood_witness.rs:16-44, 73-86` flattens all `call` steps from `then`, `else`, and `for_each` into a single sequential list and omits `exit_if`. That flat emitter is sufficient for flow-insensitive `needs` effect union checking, but it **cannot** independently prove control-flow-sensitive linear key wiping. Furthermore, synthesizing `defer key.wipe()` in the emitter when the plan only wrote an explicit final `secret_wipe` would alter the semantics being checked and mask missing error-path wipes.

Therefore, if a Blood witness is used for secret plans, we must choose explicitly between two honest designs:
1. **Structured lowering (required for Blood to witness linearity):** Lower `if`/`else`, `for_each`, `exit_if` (`return`), fallible `?` calls, `secret_open`, `defer_wipe`, and explicit `secret_wipe` faithfully into structured Blood control flow without synthesizing missing `defer` statements. Only then does `blood --json check` independently reject missing branch wipes, early-exit leaks, and `?`-before-wipe bugs.
2. **Effect-only witness (honest fallback):** Keep `blood_witness.rs` strictly as a `needs` effect-wiring witness (`service_wiring`) and rely on Bloody Tools' Rust verifier for linear lifecycle and confidentiality checks.

*Provisional syntax note:* All Noble Blood API names (`noble_blood.core.SecretKey`, `PureBlood`, `Crypto`) and expected Blood `0.0.30` diagnostics (`linear_not_consumed`, `service_wiring`) remain **provisional** until independently verified after HOLD lifts.

Illustrative structured lowering sketch (provisional, unverified on Blood `0.0.30`):

```blood
namespace plan_witness

pub service FsRead { fn invoke(tool: str) -> str fails { noble_blood.core.Error } }
pub service Secret_release_sign { fn load_bytes() -> Vec<u8> fails { noble_blood.core.Error } }

pub fn plan_main(flag: bool) -> str needs { FsRead, Secret_release_sign, noble_blood.core.Crypto } fails { noble_blood.core.Error } {
	let digest = FsRead.invoke("hash")?
	let raw = Secret_release_sign.load_bytes()?
	let key = noble_blood.core.SecretKey.from_mut<noble_blood.curves.Ed25519>(mut raw.view_of_mut())?
	defer key.wipe()
	if flag {
		let _extra = FsRead.invoke("read")?
	}
	let _sig = noble_blood.core.sign(key, digest)?
	"ok"
}

pub fn entry() -> str needs { FsRead, Secret_release_sign } fails { noble_blood.core.Error } {
	provide { noble_blood.core.PureBlood } {
		plan_main(false)
	}
}
```

### 2.5 Architecture options: witness vs runtime execution (Options A, B, and C)

A compile-time Blood witness alone does not wipe Rust memory. Three concrete architectures exist:

| Option | Verification | Runtime execution and wipe | Strengths | Real gaps and costs |
|---|---|---|---|---|
| **Option A (Rust executor, Rust `zeroize`, optional Blood witness)** | Rust verifier (`< 1 ms`) checks `needs`, linear lifecycle, and `Confidentiality`; optional structured Blood witness cross-checks `needs` and linearity. | Audited Rust crypto crates (if needed) + `zeroize::Zeroizing<Vec<u8>>`. | Keeps ~2 MiB single binary; `< 1 ms` verify; avoids pre-alpha unaudited Blood crypto at runtime; no Clang needed at runtime. | Noble Blood is only a model check, not the runtime wiper; duplicates crypto interfaces; `panic = "abort"` (`Cargo.toml:51`) skips Rust `Drop` on panics. |
| **Option B (Pre-compiled pure-Blood secret helper binary, like `bcsv` and `btoml`)** | Rust verifier on every plan (`< 1 ms`); Blood `linear struct` proved when building the helper (and optionally per plan via `blood check`). | Opt-in external Blood helper compiled with `provide { PureBlood }`, `caps: []`, no `--allow-ffi`. Receives key and input over stdin pipe, wipes via `SecretKey` + `wipe_stack()`, prints public output, exits. | Matches `src/blood.rs` helper pattern; avoids per-plan `blood build` / Clang latency; OS process exit reclaims helper address space. | Runs **unaudited pre-alpha pure-Blood crypto**; requires `blood 0.0.30` + Clang 16+ to build; requires hardening the helper boundary (see below); does not help `pass_env` MCP servers. |
| **Option C (Provisional 1.0 direction: no Noble Blood in 1.0, targeted Rust hygiene)** | Keep `src/plan/` focused on capability, path, and provenance checks. | Optionally zeroize `Hidden(String)` and audit transient `setup`/`switch` buffers in Rust; defer in-plan keyed crypto until a concrete 1.0 requirement exists. | Zero pre-alpha crypto risk; zero Blood `0.0.30` or Clang dependency; preserves ~2 MiB binary. | Does not provide in-plan HMAC/signing/AEAD; zeroizing `Hidden(String)` alone does **not** cover plain buffers in `sources.rs`, `bundled.rs` (`.npmrc`), `places.rs`, `journal.rs`, or child `pass_env` environments unless those paths are also refactored. |

**Mandatory boundary requirements if Option B is ever pursued:**
A Blood package's `caps: []` declaration is a compiler check, **not** an OS-level sandbox. Option B would still require:
1. Trusted executable resolution (`external::resolve`: absolute path, outside workspace, non-symlink, `.exe` on Windows).
2. Parent-side buffer cleanup: `src/child.rs:22-71` currently owns ordinary `Vec<u8>` buffers for stdin/stdout capture; secret-bearing stdin buffers would need explicit parent-side zeroization on both success and error.
3. Bounded stdin/stdout frames, strict wall timeout and forced termination (`Managed`), strict JSON output validation, and error mapping that never echoes child stderr/stdout diagnostics.

---

## 3. Honest prior art and concrete risks

### 3.1 Prior art comparison

| Approach | Mechanism | What it provides | Limits relative to Noble Blood `SecretKey<S>` |
|---|---|---|---|
| **Rust `zeroize` + `secrecy`** | RAII `Drop` calls volatile zeroization + compiler fence; omits `Debug`/`Display`/`Serialize`. | Automatic cleansing on normal scope exit and unwind; mature, widely audited across Rust crypto. | Affine, not linear (`mem::forget` skips drop); `panic = "abort"` (`Cargo.toml:51`) skips drop; copies from `expose_secret()` untracked. |
| **`libsodium` (`sodium_malloc` / `sodium_memzero`) and AWS-LC (`OPENSSL_cleanse`)** | Separates **guarded allocation** (`sodium_malloc`, `mlock`, guard pages against swap/over-read) from **memory cleansing** (`sodium_memzero`, `OPENSSL_cleanse`), paired with audited constant-time C/assembly crypto. | Protects against swap/core dumps (when guarded allocation is used) and timing side channels. | C/FFI dependency; no language-level linear proof unless wrapped. |
| **Austral / Linear Haskell / Clean** | Language-level linear types and capabilities. | Compile-time proof of exact-once consumption. | Language property only; does not lock OS pages, scrub registers, or verify cryptographic algorithms. |
| **Vault Agent / OS Keychains / SPIFFE** | Brokered short-lived credentials and OS key storage. | Directly addresses API token lifecycle for external MCP servers (`pass_env`). | External infrastructure; orthogonal to in-process cryptographic key wiping. |
| **Noble Blood `v0.5.0` (unverified)** | Blood `pub linear struct SecretKey<S>` wrapping `std.crypto.Secret<Vec<u8>>`, `defer key.wipe()`, `wipe_stack()`, `needs { Crypto }`. | Compile-time rejection of forgotten wipes across normal and `?` paths; algorithm-typed keys; zero-FFI pure-Blood option. | Pre-alpha, unaudited, 4 days old, single human contributor, traps skip `defer`, no `mlock`, requires Blood `0.0.30`. |

### 3.2 Concrete risks of Noble Blood `v0.5.0`

1. **Unaudited pre-alpha library (audit in progress):**
   - Noble Blood's own README and file headers warn: *"Do not use this in production. Blood is a pre-alpha language, and nobody audited its cryptography or this library. That includes the calls of AWS-LC. Inspired by the noble libraries, not affiliated with Paul Miller."*
   - Independent verification (`AUDIT-bloody-tools.md`) is still pending. Self-reported test-vector counts in the upstream README are **unverified** under HOLD, and passing functional test vectors never proves constant-time execution or absence of side channels.

2. **Immaturity and single-contributor bus factor:**
   - GitHub metadata observed `2027-01-01`: `tunnckoCoreHQ/noble-blood` was created `2026-12-28T17:52:45Z` (4 days before this review), with 2 stars, 0 forks, 1 open issue, and 1 human contributor (`tunnckoCore`: 39 commits; `depot-code-access[bot]`: 8 commits). Maintenance continuity and security-response process are unproven.

3. **Blood compiler version incompatibility (pre-hold observation):**
   - `noble-blood@v0.5.0` pins `toolchain: "0.0.30"` in `workspace.blood` (Blood `v0.0.30` released `2027-01-01`; Windows x64 zip `111.8 MiB`).
   - This host has `blood 0.0.23` (`#5451f8f8`) and no `clang` on `PATH`.
   - Pre-hold isolated probes in `$env:TEMP` against `blood 0.0.23` showed:
     - `blood 0.0.23` supports `pub linear struct`, `defer s.wipe()`, `std.crypto.Secret`, `std.mem.volatile_zero_slice`, and `pub shareable service`. A minimal `linear struct` probe passed with `defer s.wipe()` (`exit 0`, `69.7 MiB` peak RSS) and failed without it (`exit 1`, `[access] rejected linear_not_consumed`, `63.0 MiB` peak RSS).
     - `noble-blood@v0.5.0` failed on `blood 0.0.23`: `blood pkg add` for `noble_blood.hashes` and `noble_blood.curves` failed parsing sibling `pkg/awslc/package.blood:21:19: Ffi has no field 'archives'`, and `noble_blood.core` alone failed `blood 0.0.23 --json check` on two `cannot_mutate_immutable_borrow` errors (`kem.blood:52`, `secret_key.blood:48`, `168.8 MiB` peak RSS).
     - Upstream `pkg/core/wipe.blood` also claims that Blood versions before `0.0.27` allowed LLVM 18–20 to eliminate plain `volatile_zero` wipes (unverified here; Noble Blood adds `0u8.black_box()`).
   - Note: these probes prove `noble-blood@v0.5.0` is incompatible with `blood 0.0.23`; they do not prove the minimum working Blood version below `0.0.30`.

4. **FFI vs sandbox tradeoffs:**
   - Default `noble_blood.awslc.AwsLc` requires `--allow-ffi` (`allow_ffi: true`), C compilation/linking, and platform archives (AWS-LC + Argon2 C + `shim.c`), leaving Blood's zero-FFI `caps: []` model and complicating Windows/musl/macOS builds.
   - `noble_blood.core.PureBlood` avoids `--allow-ffi` and sets `caps: []`, covering all algorithms except RSA, **but** runs unaudited pure-Blood math with slower asymmetric/PQ performance (per upstream `docs/guide/speed.md`, unverified). Upstream ADR `0006` also notes that Blood cannot prevent a transitive dependency from overriding `provide` internally.

5. **Limits of linear wipe proofs (even when code compiles):**
   Per upstream `lat.md/adr/0002-linear-secret-keys.md`:
   - Runtime traps abort without running `defer key.wipe()`.
   - Copies made from `expose_bytes()` are untracked and not wiped.
   - Memory is not locked (`mlock`/`VirtualLock`), so swap and core dumps remain possible.
   - `wipe_stack()` overwrites 64 KiB (128 KiB for ML-DSA), but LLVM register allocation can still retain key data in CPU registers.

6. **Compile latency and RSS overhead:**
   - Existing `blood 0.0.23` empty witness checking takes `~250–380 ms` and `~65–70 MiB` RSS (`docs/rd/verified-tool-plans.md` §8), versus `0.47 ms` for Bloody Tools' Rust verifier. Loading `noble_blood.core` alone raised `blood 0.0.23` peak RSS to `168.8 MiB` before adding hash or curve packages.

---

## 4. Exact Step 3 feasibility spike plan (held until audit clearance)

Execute this protocol **only after** `AUDIT-bloody-tools.md` completes and Tyler explicitly clears Noble Blood for the spike.

### 4.1 Prerequisites and isolation
1. Read `AUDIT-bloody-tools.md` and incorporate any blockers or mitigations.
2. Obtain Tyler's confirmation on the spike toolchain: an isolated, SHA-256-verified `blood 0.0.30` unpacked in an ephemeral temp directory (never modifying `~/.blood` or global `PATH`), plus Clang 16+ if testing native build/run.
3. Keep `Cargo.toml` untouched during the spike. Use pure Blood only (`provide { noble_blood.core.PureBlood }`, `caps: []`, zero `--allow-ffi`).

### 4.2 Frozen spike test matrix (zero human approval prompts)

All cases run in an isolated temp workspace using synthetic keys and inputs:

| Case | Scenario | Expected compile / verify result | Expected runtime / I/O check |
|---|---|---|---|
| **S1** | Valid HMAC-SHA256 + Ed25519 plan with `needs: ["read", "secret:demo_hmac", "secret:demo_sign"]`, `defer_wipe: true`, `PureBlood` | Accepted (`exit 0`); Rust verifier and structured Blood witness agree | Produces exact RFC 4231 HMAC-SHA256 and RFC 8032 Ed25519 known-answer vectors; zero prompts |
| **S2A** | Missing wipe on normal exit (`defer_wipe: false`, no `secret_wipe`) | Rejected at compile time (`linear_not_consumed`, `exit 1`) | **0 secret reads, 0 steps executed** |
| **S2B** | Fallible `?` step or `exit_if` before explicit `secret_wipe` (no `defer_wipe`) | Rejected at compile time (`linear_not_consumed`, `exit 1`) | **0 secret reads, 0 steps executed** |
| **S2C** | Double wipe or `secret_op` after `secret_wipe` | Rejected at compile time (`linear_use_after_wipe` / move error) | **0 secret reads** |
| **S3** | Branch and loop ownership: `if` wipes key in `then` only; `for_each` tries to wipe outer key or leaks loop-local key on `break_if` | Rejected at compile time in both Rust verifier and structured Blood witness | **0 secret reads** |
| **S4** | Missing `needs` capability or unauthorized handle/op (`--experimental-plan-secrets` OFF, handle unregistered, or op not in `allowed_ops`) | Rejected at compile time (`capability_denied` / `denied` / `service_wiring`) | **0 secret reads, 0 prompts** |
| **S5** | Confidentiality taint leak: `aead_open` plaintext flowing via `$ref`, `$get`, `$coalesce`, object, array, `for_each` collect, `if.cond`, `output`, `exit_if.output`, `write`, `net`, or `backend` | Rejected at compile time (`confidentiality_denied`) | **0 secret reads**; diagnostic text contains no secret bytes |
| **S6** | Algorithm type mismatch (`SecretKey<Ed25519>` passed to AES-GCM or HMAC) | Rejected at compile time (type mismatch) | **0 secret reads** |
| **S7** | `check_only: true` dry-run mode on S1 | Returns `PlanManifest` including `secret:*` capability | **0 secret reads, 0 I/O** |

### 4.3 Measurements and matched baselines (5 alternating trials, median + IQR)
1. **Compile-time check overhead:**
   - Cold and warm `blood 0.0.30 --json check` wall time (ms) and `peak_rss_bytes` (MiB) for:
     - Baseline `plan_witness` (no Noble Blood deps),
     - `plan_witness` + `noble_blood.core` + `noble_blood.hashes` (pure Blood),
     - `plan_witness` + `noble_blood.core` + `noble_blood.curves` (pure Blood).
   - Compare against native Rust verifier latency (us).
2. **Native build and runtime overhead (requires Clang 16+):**
   - `blood build --opt` wall time, compiled binary size (bytes), peak RSS, and per-call runtime latency (us/ms) for pure-Blood HMAC-SHA256 and Ed25519 sign + `defer key.wipe()` + `wipe_stack()`.
   - Compare against an **equivalent native Rust benchmark** (HMAC-SHA256 and Ed25519 sign + `zeroize`, not raw unkeyed `sha2`).
   - Also check default release build (`cargo build --release` without the feature) to confirm `0 B` binary delta.

### 4.4 Frozen Go / No-Go gate for Step 4
- **GO to Step 4 (prototype behind off-by-default Cargo feature + `--experimental-plan-secrets`):** Requires ALL of:
  1. `AUDIT-bloody-tools.md` clears Noble Blood `v0.5.0` for R&D prototype use and Tyler approves.
  2. All cases S1–S7 pass with zero approval prompts and exact RFC 4231 / RFC 8032 test-vector parity.
  3. Native runtime execution is actually measured (if Clang 16+ is missing, **runtime GO is prohibited**; stop at compile-check-only evidence).
  4. Thresholds met: Rust verifier `< 1 ms`; warm `blood check` witness `< 500 ms` and `< 256 MiB` RSS (for opt-in witness mode); helper binary (Option B) `<= 5 MiB` and single-call overhead `<= 25 ms` median; default release binary delta `0 bytes`.
- **STOP after Step 3 (NO-GO for 1.0):** If any gate above fails, or if Bloody Tools 1.0 lacks a concrete in-plan keyed-crypto requirement justifying pre-alpha Blood `0.0.30` and Noble Blood over Option C (targeted Rust secret hygiene).
