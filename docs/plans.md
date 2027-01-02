# Verified tool plans

A plan runs a bounded sequence of tools in one request. Use it when a later call depends on an earlier result, such as reading each file that `find` returns. Only the selected output and execution statistics go back to the client.

Plans are off by default in 0.9.0 because a single request can use several enabled capabilities, including writes. Bloody Tools never prompts for approval. Start a session with only the capabilities you want a plan to use.

## Run a plan

Save this as `plan.json` in a workspace that contains `README.md`.

```json
{
  "version": 1,
  "needs": ["read"],
  "scope": {"paths": ["README.md"]},
  "limits": {"max_calls": 1},
  "steps": [
    {"op": "call", "id": "r", "tool": "read", "args": {"path": "README.md", "tail": 8}}
  ],
  "output": {"last": {"$last": {"$nonblank_lines": {"$ref": "r.data.text"}}}}
}
```

```sh
bloody-tools --allow-plans plan --check plan.json
bloody-tools --allow-plans plan plan.json
```

The first command checks the plan without executing any steps. Its manifest lists declared and inferred capabilities, static paths, required servers and Blood tools, write step IDs, and worst-case calls. The second command returns the last nonblank line in the final eight lines, or `null` if all eight are blank.

Use a workspace-relative filename, `--stdin`, or no input argument for stdin. Put `--check` on either side of the input. Supply one JSON document. Use `--root DIR` to change the workspace.

## Configure a session

Pass `--allow-plans` to `call`, `rpc`, or `mcp` at startup. The CLI `plan` command also requires this flag and enforces the same permissions. Omit the flag to keep plans out of discovery. Neither `setup` nor `switch` accepts plan flags.

For `call`, send one request on stdin. For `rpc`, send one request per line. An optional `id` identifies the reply.

```json
{"tool":"plan","args":{"plan":{"version":1,"needs":[],"steps":[],"output":{"$add":[2,3]}},"check_only":false}}
```

For MCP, start `bloody-tools mcp --allow-plans`. After initialization, send the same `args` object as `arguments` to `bloody_tools_plan` in compact or full mode.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"bloody_tools_plan","arguments":{"plan":{"version":1,"needs":[],"steps":[],"output":5},"check_only":true}}}
```

Set `check_only` to `true` for a manifest. The default is execution. MCP returns the JSON reply as text in `result.content[0]`. On success, read `data.output` and `data.stats`. Statistics include `steps_executed`, `tool_calls`, `early_exit`, `verify_us`, and `exec_us`.

| Entry in `needs` | Session requirement |
| --- | --- |
| `read` | Native workspace reads are always available. |
| `blood` | The requested [Blood data tool](blood.md) must be bundled or available under `--blood DIR`. |
| `write` | `--allow-write` for `write` and `edit`, including previews. Normal `apply` and digest rules still apply. |
| `git` | `--allow-git` in a trusted checkout. |
| `system` | `--allow-system` for host diagnostics. |
| `net` | `--allow-browser` or `--browser FILE` for `browse`. Use `--firecrawl FILE` for `scrape`. |
| `backend:alias` | A trusted `--catalog FILE` with the indexed `alias__tool`. |

The verifier checks all branches, loop bodies, and steps after an early exit before step 1. Each call needs a declared capability. Every declaration must be enabled, even if unused. A plan cannot grant itself access. Use `needs: []` for computation without tools.

For a second check of the declared effects, add `--plan-blood-check FILE` with an absolute path to a trusted Blood compiler outside the workspace. This also runs during `--check`. Bloody Tools generates a temporary module with a service call for each site and runs `blood --json check` with a five-second deadline. It omits tool arguments. The compiler checks service wiring. Rust checks paths, arguments, and limits. Blood 0.0.23 supports this check.

## Plan v1 reference

The required fields are `version` (the integer 1), `needs` (unique capability names), `steps` (an ordered array), and `output` (an expression). The optional objects are `scope` and `limits`. Unknown fields are errors.

Each step has an `op` and a unique `id`. Use 1 to 64 ASCII letters, digits, or underscores. Start with a letter or underscore. Loop item names follow the same rules and share the same namespace.

| Operation | Fields and result |
| --- | --- |
| `call` | Supply a literal `tool` name and an `args` object of expressions. Use native names such as `read`. The binding contains `ok`, `data`, `truncated`, `skipped`, and `next`. Check clipping and paging before relying on a result. |
| `let` | Bind the value of `expr`. |
| `if` | Evaluate boolean `cond` and run `then` or optional `else`. Both are step arrays. Bindings from the unselected branch read as `null`. |
| `for_each` | Iterate over array `over` in order. Bind `item` and run `steps` up to `max_iters` times. Return an array of `collect` values, defaulting to the last step's binding. An optional boolean `break_if` stops after collection. Body bindings stay local. |
| `parallel` | Supply 1 to 16 independent children in `steps`. Only `read` and `blood` calls are allowed. No `exit_if` or sibling references. Use child bindings after the block. At most two read workers run concurrently. Blood calls run serially. |
| `exit_if` | When boolean `cond` is true, return this step's `output` immediately. |

The IDs of `parallel`, `if`, and `exit_if` steps bind no values, so reference child steps directly by their own IDs.

### Expressions

Scalars are literals. Arrays and objects evaluate their members. A key starting with `$` denotes an operator and must be the only key. Pass one operand directly, as in `{"$trim":" text "}`. Pass multiple operands in an array, as in `{"$eq":[1,2]}`.

| Operators | Operands and behavior |
| --- | --- |
| `$ref`, `$get` | `$ref` takes a visible binding path such as `g.data[0].path`. `$get` takes a value and a key, zero-based index, or JSON Pointer starting with `/`. Missing members return `null`. |
| `$exists`, `$coalesce` | Test for a non-null value or choose the first non-null operand. |
| `$eq`, `$ne`, `$lt`, `$lte`, `$gt`, `$gte` | Compare two values. Ordering requires two strings or two numbers. |
| `$and`, `$or`, `$not` | Short-circuit a list of booleans or negate one boolean. |
| `$add`, `$sub`, `$mul`, `$div`, `$mod` | Two signed 64-bit integers. Division truncates toward zero. Overflow and zero divisors fail. |
| `$concat`, `$trim`, `$lines`, `$nonblank_lines` | Concatenate strings, trim one string, or split it into lines with optional blank-line removal. |
| `$join`, `$contains`, `$starts_with`, `$ends_with` | Join a string array with a separator or test one string against another. |
| `$regex_extract` | Supply text and a Rust regex up to 4,096 bytes. Return the first capture, the whole match if no groups exist, or `null`. |
| `$len`, `$count`, `$first`, `$last` | Measure characters, object fields, or array length with `$len`. The others take arrays. Empty endpoints return `null`. |
| `$slice`, `$pluck`, `$filter_eq` | Slice an array with start and exclusive end indexes. Project a named field or retain rows whose field equals the third operand. |

### Path scope

Omit `scope.paths` or include `"**"` for the whole workspace. Otherwise supply a nonempty array of relative glob patterns. A single `*` stays within one component. The verifier checks static alternatives and execution checks resolved paths again.

| Grant | Access |
| --- | --- |
| `"notes"` | The named path. An exact grant allows `ls`, `grep`, and Git on a file. A directory at that path fails the runtime file check. |
| `"*"` | Top-level entries and one level of `ls` at `.`. |
| `"dir/*"` | Direct children and `ls dir` at depth 1. |
| `"dir/**"` | Recursive traversal under `dir`, including `find`, `du`, `fuzzy`, `grep`, and Git. |
| `"**"` | Includes recursive operations at the root. Git at `.` requires whole-workspace scope. |

A dynamic `ls` depth requires recursive scope. For dynamic read and Blood paths, use literal paths, arrays of such paths, results of `ls`, `find`, or `fuzzy`, or the `path` of a grep hit. Filtering grep hits with `$filter_eq` preserves their origin. File contents and backend replies cannot supply trusted paths. Write targets must be literal relative paths.

Use `/` on every platform. Linux and macOS reject backslashes and match case exactly. Windows also accepts backslashes and matches without regard to case. Windows rejects reserved device names, colons, and trailing spaces or dots. All platforms reject absolute paths, drive prefixes, `..`, `.git`, NUL, CR, and LF. Workspace link restrictions still apply.

Scope covers native workspace path arguments. It cannot restrict network destinations, host diagnostics, or what an external server does with its arguments. Treat the [backend catalog](backends.md) as trusted launch configuration.

### Limits and failures

| Field | Default | Inclusive range |
| --- | ---: | ---: |
| `limits.max_calls` | 32 | 1 to 64 |
| `limits.max_output_bytes` | 32768 | 1 to 131072 |
| `limits.timeout_ms` | 15000 | 100 to 30000 |

The call budget uses the larger branch of each `if` and the maximum iterations of each loop. Early exits never reduce this estimate. Plan input is limited to 128 KiB and JSON nesting to 40 levels. Other limits include 64 steps, 4 step levels, 1 to 64 iterations per loop, 128 total iterations, 4,096 expression evaluations, 1,024 array elements, 128 KiB per string, and 2 MiB of bindings. [Individual tool limits](commands.md#limits-and-exit-codes) still apply.

`scope.paths` accepts up to 64 patterns of 1,024 bytes each. Verification compiles at most 16 regexes with 8,192 pattern bytes in total. The manifest can list up to 256 static paths and must fit in 128 KiB. Each expression, loop collection, and the full set of bindings must fit in 2 MiB and 131,072 retained units. Arrays and objects cost more units than scalars.

Verification and execution share `limits.timeout_ms`. A verification error runs zero steps. File types, dynamic arguments, and data-dependent conditions can still fail during execution. A running tool can finish after the deadline. If a plan fails after an applied write, network call, or backend call completes, the error sets `outcome_unknown` to `true` and names the completed step IDs. Inspect their effects before retrying.

A backend can return `isError` after partial server-side work, so inspect external state before retrying.

Check `error.code` and `error.message`. Fix invalid JSON or fields for `invalid_json` and `invalid_argument`. Check `needs` for `capability_denied` and session permissions or paths for `denied`. Both denials exit with code 4 for an enabled CLI plan. Narrow work for `limit` or `timeout`. Check operands for `type_error` or `arithmetic`. Inspect the diagnostic for `blood_check`, `backend_error`, or an underlying tool error. If the outcome is unknown, verify external state before retrying.

## Reproduce the benchmark

Build and run in the repository root. On Windows append `.exe` to both executable paths.

```sh
cargo build --locked --release -j 2 --bin bloody-tools
cargo build --locked --release -j 2 --example plan_bench
target/release/examples/plan_bench target/release/bloody-tools 15
```

The trial count defaults to 15 and must be at least 5. Append `--blood-compiler PATH` to time the optional witness separately.

Each trial alternates between two initialized local MCP sessions. Both read a tail, follow clipped grep context, select JSON, count filtered JSONL rows, compare files, and read files found in a directory. The benchmark checks every answer against synthetic fixtures. A third session rejects an unsafe plan before its first write and checks that no sentinel exists.

The JSON summary reports calls, reply bytes including MCP framing, wall time in milliseconds, and plan verification in microseconds. Each distribution gives the median and minimum to maximum range. Timing includes request construction and reply parsing. It excludes process startup, initialization, and fixture creation. No network or model calls are needed.
