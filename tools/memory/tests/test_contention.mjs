// Test 3: Six concurrent writers (3 bloody-tools-memory + 3 official server-memory 2.2.4),
// 100 entity additions each on one shared JSONL file = 600 total additions.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ensureOfficialMemory224 } from "./official_helper.mjs";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const binPath = path.resolve(argValue("--bin") ?? process.env.BLOODY_TOOLS_MEMORY_BIN ?? "target/bloody-tools-memory.exe");
const officialPath = ensureOfficialMemory224(argValue("--official") ?? process.env.OFFICIAL_MEMORY_JS);
assert(fs.existsSync(binPath), `Missing bloody-tools-memory binary: ${binPath}`);

function startServer(label, cmd, args, filePath) {
  const p = spawn(cmd, args, {
    env: { ...process.env, MEMORY_FILE_PATH: filePath },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
  let buf = "";
  let stderr = "";
  const waiters = new Map();
  let nextId = 0;
  p.stdout.setEncoding("utf8").on("data", (chunk) => {
    buf += chunk;
    let nl;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      if (!line.trim()) continue;
      const msg = JSON.parse(line);
      if (msg.id !== undefined && waiters.has(msg.id)) {
        const w = waiters.get(msg.id);
        waiters.delete(msg.id);
        w.resolve(msg);
      }
    }
  });
  p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
  p.on("close", (code) => {
    for (const [, w] of waiters) w.reject(new Error(`${label} exited early (${code}). stderr=${stderr}`));
    waiters.clear();
  });
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => {
        waiters.delete(id);
        reject(new Error(`${label} timeout on ${method}. stderr=${stderr}`));
      }, 60_000);
      t.unref();
      waiters.set(id, {
        resolve: (m) => {
          clearTimeout(t);
          resolve(m);
        },
        reject: (e) => {
          clearTimeout(t);
          reject(e);
        },
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  return {
    label,
    async init() {
      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: label, version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    },
    call: (name, argumentsObj) => ask("tools/call", { name, arguments: argumentsObj }),
    async close() {
      p.stdin.end();
      const res = await new Promise((resolve, reject) => {
        if (p.exitCode !== null || p.signalCode !== null) {
          resolve({ code: p.exitCode, signal: p.signalCode });
          return;
        }
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${label} hung on close() after stdin EOF. stderr=${stderr}`));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(res.signal, null, `${label} exited with signal ${res.signal} on close(). stderr=${stderr}`);
      assert.equal(res.code, 0, `${label} exited with code ${res.code} on close(). stderr=${stderr}`);
    },
    getStderr: () => stderr,
  };
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-contention-"));
const sharedFile = path.join(tmpDir, "shared.jsonl");

try {
  const writers = [
    startServer("blood-0", binPath, [], sharedFile),
    startServer("blood-1", binPath, [], sharedFile),
    startServer("blood-2", binPath, [], sharedFile),
    startServer("official-0", process.execPath, [officialPath], sharedFile),
    startServer("official-1", process.execPath, [officialPath], sharedFile),
    startServer("official-2", process.execPath, [officialPath], sharedFile),
  ];

  await Promise.all(writers.map((w) => w.init()));

  const t0 = Date.now();
  const PER_WRITER = 100;
  await Promise.all(
    writers.map(async (w, wi) => {
      for (let i = 0; i < PER_WRITER; i++) {
        const name = `${w.label}_item_${i}`;
        const res = await w.call("create_entities", {
          entities: [{ name, entityType: wi < 3 ? "blood" : "official", observations: [`obs_${wi}_${i}`] }],
        });
        assert.equal(res.result?.isError ?? false, false, `${w.label} call ${i} failed: ${JSON.stringify(res)} stderr=${w.getStderr()}`);
      }
    })
  );
  const elapsedMs = Date.now() - t0;

  // Read via Blood and verify all 600 entities exist
  const finalRead = await writers[0].call("read_graph", {});
  assert.equal(finalRead.result?.isError ?? false, false);
  const entities = finalRead.result.structuredContent.entities;
  const names = new Set(entities.map((e) => e.name));

  await Promise.all(writers.map((w) => w.close()));

  const expectedTotal = writers.length * PER_WRITER;
  let missing = 0;
  for (let wi = 0; wi < writers.length; wi++) {
    const prefix = wi < 3 ? `blood-${wi}` : `official-${wi - 3}`;
    for (let i = 0; i < PER_WRITER; i++) {
      if (!names.has(`${prefix}_item_${i}`)) missing++;
    }
  }
  assert.equal(entities.length, expectedTotal, `Expected ${expectedTotal} entities, got ${entities.length}`);
  assert.equal(missing, 0, `Missing ${missing} entities`);

  const dirEntries = fs.readdirSync(tmpDir);
  const leftovers = dirEntries.filter((f) => f !== "shared.jsonl");
  assert.deepEqual(leftovers, [], `Leftover files after 6-writer contention: ${leftovers.join(", ")}`);

  console.log(`CONTENTION PASS: 6 writers (3 Blood + 3 Official) x ${PER_WRITER} = ${entities.length}/${expectedTotal} entities preserved, 0 leftovers, ${elapsedMs} ms`);

  // Stress test: bloody-tools-memory writer doing 200 sequential writes while 2 busy readers continuously read the same file
  for (const readerKind of ["blood", "official"]) {
    const subDir = fs.mkdtempSync(path.join(tmpDir, `busy-${readerKind}-`));
    const stressFile = path.join(subDir, "stress.jsonl");
    const seed = Array.from({ length: 1500 }, (_, i) =>
      JSON.stringify({ type: "entity", name: `s${i}`, entityType: "t", observations: ["o"] })
    ).join("\n") + "\n";
    fs.writeFileSync(stressFile, seed, "utf8");

    const writer = startServer("blood-writer", binPath, [], stressFile);
    const readers =
      readerKind === "blood"
        ? [startServer("blood-r0", binPath, [], stressFile), startServer("blood-r1", binPath, [], stressFile)]
        : [
            startServer("official-r0", process.execPath, [officialPath], stressFile),
            startServer("official-r1", process.execPath, [officialPath], stressFile),
          ];
    await Promise.all([writer.init(), ...readers.map((r) => r.init())]);

    let stop = false;
    let totalReads = 0;
    let failedReads = 0;
    const readerLoops = readers.map(async (r) => {
      while (!stop) {
        const res = await r.call("read_graph", { observationLimit: 0 });
        if (res.error || res.result?.isError) failedReads++;
        totalReads++;
      }
    });

    const WRITES = 200;
    let failedWrites = 0;
    const st0 = Date.now();
    for (let i = 0; i < WRITES; i++) {
      const res = await writer.call("create_entities", {
        entities: [{ name: `bw_${i}`, entityType: "w", observations: [] }],
      });
      if (res.error || res.result?.isError) failedWrites++;
    }
    const sElapsed = Date.now() - st0;
    stop = true;
    await Promise.all(readerLoops);
    await Promise.all([writer.close(), ...readers.map((r) => r.close())]);

    const leftovers2 = fs.readdirSync(subDir).filter((f) => f !== "stress.jsonl");
    assert.equal(failedWrites, 0, `Busy-reader stress (${readerKind} readers) had ${failedWrites}/${WRITES} failed writes`);
    assert.equal(failedReads, 0, `Busy-reader stress (${readerKind} readers) had ${failedReads} failed reads`);
    assert.deepEqual(leftovers2, [], `Leftovers after busy-reader stress (${readerKind}): ${leftovers2.join(", ")}`);
    console.log(
      `BUSY-READER STRESS PASS (bloody-tools-memory writer + 2 ${readerKind} readers): failed writes ${failedWrites}/${WRITES} in ${sElapsed} ms, reads=${totalReads}, failed reads=${failedReads}`
    );
  }
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
