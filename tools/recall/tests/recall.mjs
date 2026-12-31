// Run against a release binary. The temporary project belongs only to this test.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { withServer } from "../../memory/tests/memory_client.mjs";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-recall-cases-"));
const legacy = path.join(dir, "memory.jsonl");
const args = ["--db", path.join(dir, "test.db"), "--legacy", legacy];
try {
  await withServer(process.argv[2], args, async call => {
    const text = async (name, args) => (await call(name, args)).content[0].text;
    const remember = (claim, rest = {}) => text("remember", { entity: "Example", source: "test", claim, ...rest });
    const recall = (query, rest = {}) => text("recall", { query, ...rest });
    const expand = id => text("expand_memory", { id });

    const first = await remember("Retry   limit is 3");
    assert.equal(await remember("  retry limit IS 3 "), first);
    const other = await remember("Retry limit is 3", { source: "decision-2" });
    assert.notEqual(other, first);
    assert.match(await expand(other), /Source: decision-2/);
    assert.doesNotMatch(await expand(first), /decision-2/);

    const old = await remember("Previous region", { slot: "region", original: "History" });
    const next = await remember("Current region", { slot: "region" });
    assert((await expand(old)).includes("Replaced by " + next));
    assert((await expand(old)).endsWith("History"));
    assert.equal(await recall("Previous"), "");
    for (const [entity, claim] of [["service-a", "us-east"], ["service-b", "eu-west"]]) {
      await remember(claim, { entity, slot: "region" });
    }
    assert.equal((await recall("service")).split("\n").length, 2);

    for (const authority of ["observation", "decision", "rule"]) {
      await remember("Worker count " + authority, { authority });
    }
    const ranked = await recall("worker count");
    assert.deepEqual(ranked.split("\n").map(line => line.match(/^\[n\d+ (\w+)\]/)[1]), ["rule", "decision", "note"]);
    assert.equal((await recall("worker", { limit: 2 })).split("\n").length, 2);
    const promoted = await remember("Promote this");
    assert.equal(await remember("Promote this", { authority: "decision" }), promoted);
    assert.equal(await remember("Promote this", { authority: "observation" }), promoted);
    assert.match(await recall("promote"), / decision\]/);

    await remember("amber quartz");
    assert.match(await recall("quartz amber"), /amber quartz/);
    assert.equal(await recall("quar amber"), "");
    await remember("L'élève étudie à l'école");
    assert.match(await recall("ÉLÈVE"), /élève/);
    await remember("Red OR blue");
    await remember("Red and blue");
    assert.equal((await recall("red OR blue")).split("\n").length, 1);

    await remember("日本語🌲".repeat(50), { entity: "Trees" });
    const clipped = await recall("Trees", { budgetBytes: 47 });
    assert(Buffer.byteLength(clipped) <= 47 && clipped.endsWith("…") && !clipped.includes("\uFFFD"));
    for (const area of ["North", "South", "West"]) {
      await remember(area + " meridian " + "survey notes ".repeat(123));
    }
    const limited = await recall("meridian");
    assert.equal(Buffer.byteLength(limited), 4096);
    assert.equal(limited.split("\n").length, 3);
    assert(limited.endsWith("…"));
    const maxClaim = "é".repeat(2048);
    await remember(maxClaim);
    await assert.rejects(remember(maxClaim + "a"), /4096 UTF-8 bytes/);

    const originals = [
      "alpha  \r\nbeta\t \r\n😀 emoji  \r\nfamily 👩‍👩‍👧‍👦\t\r\nomega  ",
      ...[1023, 1024, 1025].map(n => "a".repeat(n)),
      "X".repeat(1500) + "a", "X".repeat(1500) + "b",
      "é".repeat(524288),
    ];
    const ids = new Set();
    for (const original of originals) {
      const id = await remember("Evidence", { original });
      ids.add(id);
      assert((await expand(id)).endsWith(original));
    }
    assert.equal(ids.size, originals.length);
    await assert.rejects(remember("Oversized", { original: "é".repeat(524288) + "a" }), /1048576 bytes/);
    await remember("Archived", { original: "Vaultstamp" });
    assert.equal(await recall("Vaultstamp"), "");

    const rows = ["alpha", "beta"].map(name => JSON.stringify({
      type: "entity", entityType: "service", name, observations: [name + " note"],
    }));
    fs.writeFileSync(legacy, rows.join("\n"));
    const saved = await recall("alpha");
    assert.match(saved, /^\[j/);
    fs.writeFileSync(legacy, rows.reverse().join("\n"));
    assert.equal(await recall("alpha"), saved);
  });
  console.log("Recall fixtures passed");
} finally {
  fs.rmSync(dir, { recursive: true, force: true });
}
