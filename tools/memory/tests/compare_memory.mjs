// Run from the repository root with two release builds, baseline first.
import assert from "node:assert/strict";
import { withServer } from "./memory_client.mjs";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const binaries = process.argv.slice(2);
assert.equal(binaries.length, 2, "Pass the baseline and candidate executable paths");
const directory = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-recall-"));
const body = "Synthetic observation text for performance measurement across five megabytes. ".repeat(5);
const count = 10910;
const records = Array.from({ length: count }, (_, i) => ({
  type: "entity", name: `Entity_${i}`, entityType: i % 5 ? "Note" : "Service",
  observations: [body, `tag_${i}`],
}));
const input = records.map(r => JSON.stringify(r)).join("\n") + "\n";

async function trial(exe, file) {
  fs.writeFileSync(file, input);
  const samples = {};
  async function time(call, label, name, args) {
    const start = performance.now();
    const result = await call(name, args);
    (samples[label] ??= []).push(performance.now() - start);
    return result.structuredContent;
  }
  function checkHit(result, index) {
    const { name, entityType, observations } = records[index];
    assert.deepEqual(result, { entities: [{ name, entityType, observations }], relations: [] });
  }
  await withServer(exe, ["--file", file], async (call) => {
    checkHit(await time(call, "firstOpen", "open_nodes", { names: ["Entity_42"] }), 42);
    for (let i = 0; i < 12; i++) {
      const index = count - 1 - i;
      checkHit(await time(call, "open", "open_nodes", { names: [records[index].name] }), index);
      checkHit(await time(call, "early", "search_nodes", { query: "Entity_1", limit: 1 }), 1);
      checkHit(await time(call, "late", "search_nodes", { query: `TAG_${index}` }), index);
      assert.deepEqual(await time(call, "miss", "search_nodes", { query: `missing_${i}` }), { entities: [], relations: [] });
    }
    for (let i = 0; i < 8; i++) {
      const entityName = "Entity_42", contents = [`new_note_${i}`];
      const result = await time(call, "write", "add_observations", { observations: [{ entityName, contents }] });
      assert.deepEqual(result.results, [{ entityName, addedObservations: contents }]);
    }
    const stored = fs.readFileSync(file, "utf8").trimEnd().split("\n").map(line => JSON.parse(line));
    const expected = structuredClone(records);
    for (let i = 0; i < 8; i++) expected[42].observations.push(`new_note_${i}`);
    assert.deepEqual(stored, expected);
  });
  return samples;
}

try {
  const runs = [];
  for (let round = 0; round < 5; round++) {
    for (const side of round % 2 ? [1, 0] : [0, 1]) {
      const samples = await trial(binaries[side], path.join(directory, `${side}.jsonl`));
      runs.push({ round, side, samples });
    }
  }
  console.log(JSON.stringify({ count, bytes: Buffer.byteLength(input), binaries, runs }));
} finally {
  fs.rmSync(directory, { recursive: true, force: true });
}
