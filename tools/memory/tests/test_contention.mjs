// Test 3: Six concurrent writers (3 brisk-memory + 3 official server-memory 2.2.4),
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

const binPath = path.resolve(argValue("--bin") ?? process.env.BRISK_MEMORY_BIN ?? "target/brisk-memory.exe");
const officialPath = ensureOfficialMemory224(argValue("--official") ?? process.env.OFFICIAL_MEMORY_JS);
assert(fs.existsSync(binPath), `Missing brisk-memory binary: ${binPath}`);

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
      await new Promise((r) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          r();
        }, 3000);
        t.unref();
        p.once("close", () => {
          clearTimeout(t);
          r();
        });
      });
    },
    getStderr: () => stderr,
  };
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "brisk-contention-"));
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
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
