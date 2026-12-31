import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { withServer } from "./memory_client.mjs";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-snapshot-"));
const file = path.join(dir, "notes.jsonl");
const args = ["--file", file];
const bin = process.argv[2];
const entry = { type: "entity", name: "project", entityType: "test", observations: ["first"], extra: 7 };
const add = (call, value) => call("add_observations", {
  observations: [{ entityName: entry.name, contents: [value] }],
});
function outsideEdit(from, to) {
  const before = fs.statSync(file);
  fs.writeFileSync(file, fs.readFileSync(file, "utf8").replace(from, to));
  fs.utimesSync(file, before.atime, before.mtime);
  assert.equal(fs.statSync(file).size, before.size);
}

try {
  fs.writeFileSync(file, JSON.stringify(entry) + "\n");
  await withServer(bin, args, async a => {
    const read = async () => (await a("open_nodes", { names: [entry.name] })).structuredContent.entities;
    assert.deepEqual((await read())[0].observations, ["first"]);
    outsideEdit("first", "later");
    assert.deepEqual((await read())[0].observations, ["later"]);
    await add(a, "second");
    outsideEdit("second", "latest");
    await add(a, "third");
    assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).extra, 7);
    assert.deepEqual((await read())[0].observations, ["later", "latest", "third"]);
    await withServer(bin, args, async b => {
      await add(b, "external");
      assert.equal((await read())[0].observations.at(-1), "external");
      await Promise.all([add(a, "writer-a"), add(b, "writer-b")]);
      const obs = (await read())[0].observations;
      assert.deepEqual(obs.sort(), ["external", "later", "latest", "third", "writer-a", "writer-b"]);
    });
    const all = (await read())[0].observations;
    for (const observationLimit of [0, 1, all.length, all.length + 1]) {
      const result = await a("read_graph", { entityTypes: ["test"], observationLimit });
      const [entity] = result.structuredContent.entities;
      assert.equal(entity.observationCount, all.length);
      assert.deepEqual(entity.observations, all.slice(0, observationLimit));
    }
    const full = await a("read_graph", {});
    assert.deepEqual(full.structuredContent.entities[0].observations, all);
    assert(!("observationCount" in full.structuredContent.entities[0]));
    fs.unlinkSync(file);
    assert.deepEqual(await read(), []);
    fs.writeFileSync(file, JSON.stringify(entry) + "\n");
    assert.deepEqual((await read())[0].observations, ["first"]);
  });
  const untouched = '{ "type":"entity","name":"other","entityType":"test","observations":[],"extra":12 }';
  const relation = { from: entry.name, to: "other", relationType: "uses" };
  fs.writeFileSync(file, [JSON.stringify(entry), untouched].join("\n") + "\n");
  await withServer(bin, args, async call => {
    await add(call, "second");
    await call("create_relations", { relations: [relation] });
    await add(call, "third");
    const saved = fs.readFileSync(file, "utf8");
    assert(saved.split("\n").includes(untouched));
    assert.equal(JSON.parse(saved.split("\n")[0]).extra, 7);
    await assert.rejects(call("create_entities", {
      entities: [{ name: "third", entityType: "test", observations: [] }],
    }), /MEMORY_MAX_ENTITIES/);
    assert.equal(fs.readFileSync(file, "utf8"), saved);
    await add(call, "fourth");
    await assert.rejects(call("add_observations", {
      observations: [{ entityName: "missing", contents: ["ignored"] }],
    }), /not found/);
    await call("delete_observations", { deletions: [{ entityName: entry.name, observations: ["second"] }] });
    await call("delete_relations", { relations: [relation] });
    await call("delete_entities", { entityNames: ["other"] });
    const graph = (await call("read_graph", {})).structuredContent;
    assert.deepEqual(graph.relations, []);
    assert.equal(graph.entities.length, 1);
    assert.deepEqual(graph.entities[0].observations, ["first", "third", "fourth"]);
    assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).extra, 7);
  }, { env: { ...process.env, MEMORY_MAX_ENTITIES: "2" } });

  const unknown = '{"type":"custom","payload":"retain"}';
  fs.writeFileSync(file, [JSON.stringify(entry), "bad line", unknown].join("\n") + "\n");
  let warnings = "";
  await withServer(bin, args, async call => {
    await call("open_nodes", { names: [entry.name] });
    await call("search_nodes", { query: "first" });
    await add(call, "second");
    await add(call, "third");
  }, { onWarning: chunk => { warnings += chunk; } });
  assert.equal(warnings.match(/Skipping malformed line/g)?.length, 4);
  const lines = fs.readFileSync(file, "utf8").split("\n");
  assert(lines.includes(unknown) && lines.includes("bad line"));
  await assert.rejects(withServer(process.execPath, ["-e", "process.exit(7)"], async () => {}),
    /Server closed stdout|EPIPE|ECONNRESET/);
  assert.deepEqual(fs.readdirSync(dir), ["notes.jsonl"]);
  console.log("Snapshot freshness, cached saves, two writers, limits, warnings and deletion passed");
} finally {
  fs.rmSync(dir, { recursive: true, force: true });
}
