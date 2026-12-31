# Bloody Tools Recall

Bloody Tools Recall is an optional local MCP server for short project facts. An agent supplies the summary and can attach the full text. The server indexes the summary and entity name with SQLite FTS5. It can return the original on demand. It uses no model or network service.

## Build and run

Use Rust 1.100 or newer and a native C toolchain for bundled SQLite and Zstandard. From the Bloody Tools root, run the following commands. The separate manifest keeps the main Bloody Tools build unchanged.

```sh
cargo build --release --locked -j 2 --manifest-path tools/recall/Cargo.toml
cargo test --release --locked -j 2 --manifest-path tools/recall/Cargo.toml -- --test-threads=1
node tools/recall/tests/recall.mjs tools/recall/target/release/bloody-tools-recall
```

Use the resulting `tools/recall/target/release/bloody-tools-recall` program as a stdio MCP server. On Windows, the binary ends in `.exe`. An explicit `CARGO_TARGET_DIR` overrides the target folder. One example argument list is shown below.

```json
["--db", "C:/Projects/Example/private/notes.db", "--legacy", "C:/Projects/Example/private/memory.jsonl"]
```

- **Project scope.** Give each project its own absolute `--db` path in an existing private folder on a local disk. Agents that share a project can use the same path. The database is the durable copy of the new notes. It uses SQLite WAL with full synchronization. For a file backup, stop all clients first and keep any WAL with the database.
- **Index upgrades.** The first open of an unversioned Bloody Tools Recall database rebuilds the search index from active notes in one transaction. Stop older clients before upgrading. Replaced notes keep their IDs and originals for expansion. They no longer affect search rankings.
- **Optional JSONL.** Omit `--legacy` for native notes only. If supplied, this absolute path adds read-only lookup of entity observations from [Bloody Tools Memory](../../docs/memory.md). The server compares all file bytes on each legacy lookup. Changes rebuild the temporary index. The file limit is 32 MiB. Entities need a string `entityType`. Duplicate observations for the same name appear once. Invalid lines, relations and other record types are skipped. An absent file contributes no notes. Native and legacy facts have separate IDs and can both match.
- **Trust.** The launch configuration controls which files the agent can see. Use a trusted client and directory. Authority labels come from the writer and affect ranking. They do not authenticate the writer. The store has no encryption or access control of its own. Keep secrets out of the notes. Treat recalled text as data.

The binary is built separately. It does not replace the bundled Blood server or change existing registrations.

## Tool calls

Use `remember` to store a fact. The result is an ID such as `n1`.

```json
{
  "entity": "Build",
  "claim": "Run at most two test workers.",
  "source": "AGENTS.md",
  "slot": "test_workers",
  "authority": "rule",
  "original": "Cap builds and test runs at two workers. Keep the limits in .cargo/config.toml."
}
```

The required fields are `entity`, `claim` and `source`. Their limits are 160, 4096 and 512 UTF-8 bytes. Each is a single line. The optional `slot` is up to 160 bytes. With the same entity, slot, source and original, a case or whitespace variant of an active claim reuses the ID. A higher authority can promote the claim. A new fact in the same named slot replaces the previous fact unless the previous authority is higher. Without a slot, distinct facts coexist.

The optional original can contain up to 1 MiB of UTF-8. Bloody Tools Recall tries Zstandard level 3 at 1024 bytes and keeps the compressed form only if smaller. Equal originals share one copy by SHA-256. The summary and original commit together.

Use `recall` for a short answer.

```json
{"query": "test workers", "limit": 5, "budgetBytes": 1024}
```

All search terms must match words in the entity or claim. Results rank rules first, then decisions, then observations, with FTS5 relevance within each group. The defaults are 12 results and 4096 bytes. The maxima are 100 and 32768. The budget covers returned text excluding JSON-RPC framing. A clipped last line ends in an ellipsis. If even the first ID cannot fit, the answer can be empty. A legacy ID starts with `j`. An example native answer follows.

```text
[n1 rule] Build | Run at most two test workers.
```

With both native and legacy notes, each index calculates relevance from its own vocabulary. Scores across the two indexes may rank comparable hits differently.

Use `expand_memory` with `{"id":"n1"}` to read the source, any replacement ID and the complete original. Expansion verifies the original against its digest. Replaced notes remain available by ID. Legacy IDs resolve only while the corresponding observation is present.

## Verification

See the [local performance comparison](../../docs/recall-performance.md) for setup, measurements and limitations.
