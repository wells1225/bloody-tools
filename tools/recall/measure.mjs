// Exercise actual MCP stdio. One process at a time, no installed servers or user notes.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { withServer } from "../memory/tests/memory_client.mjs";

const [blood, rust] = process.argv.slice(2);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-index-"));
const db = path.join(dir, "project.db");
const file = path.join(dir, "legacy.jsonl");
const body = "Synthetic observation text for performance measurement across five megabytes. ".repeat(5);
const count = 10910;
const input = Array.from({ length: count }, (_, i) => JSON.stringify({
  type: "entity", name: `Entity_${i}`, entityType: i % 5 ? "Note" : "Service", observations: [body, `tag_${i}`],
})).join("\n") + "\n";
const runs = [];
try {
  fs.writeFileSync(file, input);
  // Use the real durable writer to populate the native index, out of the timed region.
  await withServer(rust, ["--db", db], async call => {
    for (let i = 0; i < count; i++) {
      const result = await call("remember", { entity: `Entity_${i}`, claim: `tag_${i}`, source: "fixture", original: body });
      assert.equal(result.content[0].text, `n${i + 1}`);
    }
  });
  for (let round = 0; round < 5; round++) {
    const order = ["blood", "legacy", "native"];
    if (round % 2) order.reverse();
    for (const kind of order) {
      const args = {
        blood: ["--file", file],
        legacy: ["--db", path.join(dir, "legacy.db"), "--legacy", file],
        native: ["--db", db],
      }[kind];
      await withServer(kind === "blood" ? blood : rust, args, async call => {
        const samples = {};
        async function measure(label, tool, args) {
          const start = performance.now();
          const result = await call(tool, args);
          (samples[label] ??= []).push(performance.now() - start);
          return result.content[0].text;
        }
        const payload = [];
        for (let i = 0; i <= 12; i++) {
          const index = count - 1 - i;
          const query = `tag_${index}`;
          const text = await measure(i ? "warm" : "first", kind === "blood" ? "search_nodes" : "recall", { query });
          assert(text.includes(`Entity_${index}`) && text.includes(query));
          if (kind === "blood") assert.equal(JSON.parse(text).entities.length, 1);
          else assert.equal(text.split("\n").length, 1);
          payload.push(Buffer.byteLength(text));
        }
        if (kind === "native") {
          for (let i = 0; i < 8; i++) {
            const original = body.repeat(16) + round + i;
            const id = await measure("remember", "remember", {
              entity: "Project", claim: `Build ${round}.${i}`, source: "test", original,
            });
            const full = await measure("expand", "expand_memory", { id });
            assert(full.endsWith(original));
          }
        }
        runs.push({ kind, round, samples, payload });
      });
    }
  }
  assert.equal(fs.readFileSync(file, "utf8"), input);
  console.log(JSON.stringify({ count, bytes: Buffer.byteLength(input), runs }));
} finally {
  fs.rmSync(dir, { recursive: true, force: true });
}
