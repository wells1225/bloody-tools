// Test 5: Private memory (waiting and after 5,000 calls), startup time, and latency per call
// on an empty file and on a synthetic 5 MB file, comparing bloody-tools-memory vs official (plain node & npx).
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ensureOfficialMemory224 } from "./official_helper.mjs";
import { formatCountedProcs, measureProcessTrees } from "../../mcp-stdio/tests/mem_helper.mjs";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const binPath = path.resolve(argValue("--bin") ?? process.env.BLOODY_TOOLS_MEMORY_BIN ?? "target/bloody-tools-memory.exe");
const officialPath = ensureOfficialMemory224(argValue("--official") ?? process.env.OFFICIAL_MEMORY_JS);
assert(fs.existsSync(binPath), `Missing bloody-tools-memory binary: ${binPath}`);
const nodeBinDir = path.dirname(process.execPath);
const npxCandidates = [
  path.join(nodeBinDir, "node_modules", "npm", "bin", "npx-cli.js"),
  path.resolve(nodeBinDir, "..", "lib", "node_modules", "npm", "bin", "npx-cli.js"),
];
const npxCli = npxCandidates.find((p) => fs.existsSync(p)) ?? null;
if (!npxCli) {
  console.log(`SKIP npx benchmark: npx-cli.js not found next to ${process.execPath} (checked ${npxCandidates.join(", ")})`);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const med = (arr) => {
  const s = [...arr].sort((a, b) => a - b);
  return s[s.length >> 1];
};
const p95 = (arr) => {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor(s.length * 0.95))];
};

function measurePrivateTrees(pids) {
  return measureProcessTrees(pids);
}

function startServer(cmd, args, filePath) {
  const t0 = performance.now();
  const p = spawn(cmd, args, {
    env: { ...process.env, MEMORY_FILE_PATH: filePath },
    stdio: ["pipe", "pipe", "ignore"],
    windowsHide: true,
  });
  let buf = "";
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
        w(msg);
      }
    }
  });
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => reject(new Error(`timeout on ${method}`)), 30_000);
      t.unref();
      waiters.set(id, (m) => {
        clearTimeout(t);
        resolve(m);
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  return {
    proc: p,
    call: (name, argumentsObj) => ask("tools/call", { name, arguments: argumentsObj }),
    async ready() {
      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "perf", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
      await ask("tools/list");
      return performance.now() - t0;
    },
    async close() {
      p.stdin.end();
      const res = await new Promise((resolve, reject) => {
        if (p.exitCode !== null || p.signalCode !== null) {
          resolve({ code: p.exitCode, signal: p.signalCode });
          return;
        }
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`Server (${cmd}) hung on close() after stdin EOF`));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(res.signal, null, `Server (${cmd}) exited with signal ${res.signal} on close()`);
      assert.equal(res.code, 0, `Server (${cmd}) exited with code ${res.code} on close()`);
    },
  };
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-perf-"));

try {
  // 1. Start time (median of 3) & idle private memory (waiting 10s) for blood, official-node, and optional official-npx
  const specs = {
    blood: [binPath, []],
    node: [process.execPath, [officialPath]],
  };
  const idleKinds = ["blood", "node"];
  if (npxCli) {
    specs.npx = [process.execPath, [npxCli, "-y", "@modelcontextprotocol/server-memory@2.2.4"]];
    idleKinds.push("npx");
  }

  const readyMs = { blood: [], node: [], npx: [] };
  const idleProcs = [];
  try {
    for (let r = 0; r < 3; r++) {
      for (const k of idleKinds) {
        const f = path.join(tmpDir, `idle-${k}-${r}.jsonl`);
        const s = startServer(specs[k][0], specs[k][1], f);
        readyMs[k].push(await s.ready());
        idleProcs.push({ k, s });
      }
    }
    await sleep(10_000);
    const memTrees = measurePrivateTrees(idleProcs.map((x) => x.s.proc.pid));
    const idleMiB = { blood: [], node: [], npx: [] };
    const idleProcLogs = { blood: [], node: [], npx: [] };
    idleProcs.forEach((x, i) => {
      idleMiB[x.k].push(memTrees[i].mib);
      idleProcLogs[x.k].push(formatCountedProcs(memTrees[i].procs));
    });

    // 2. 5,000 calls memory check on blood & node (reusing copy 0 of each)
    const after5kMiB = {};
    for (const k of ["blood", "node"]) {
      const target = idleProcs.find((x) => x.k === k).s;
      await target.call("create_entities", { entities: [{ name: "Warm", entityType: "T", observations: ["hello"] }] });
      const t0 = performance.now();
      for (let i = 0; i < 5000; i++) {
        const res =
          i % 2 === 0
            ? await target.call("open_nodes", { names: ["Warm"] })
            : await target.call("search_nodes", { query: "hello" });
        assert.equal(res.result?.isError ?? false, false);
      }
      const dur = performance.now() - t0;
      const [afterTree] = measurePrivateTrees([target.proc.pid]);
      after5kMiB[k] = { mem: afterTree.mib, ms: dur, procs: formatCountedProcs(afterTree.procs) };
    }

    // 3. Empty file latency per call (50 calls each)
    const emptyLat = { blood: {}, node: {} };
    for (const k of ["blood", "node"]) {
      const ef = path.join(tmpDir, `empty-${k}.jsonl`);
      const s = startServer(specs[k][0], specs[k][1], ef);
      await s.ready();
      for (const [op, tool, args] of [
        ["read_graph", "read_graph", {}],
        ["search_nodes", "search_nodes", { query: "alpha" }],
        ["open_nodes", "open_nodes", { names: ["Missing"] }],
      ]) {
        const times = [];
        for (let i = 0; i < 50; i++) {
          const t = performance.now();
          const r = await s.call(tool, args);
          times.push(performance.now() - t);
          assert.equal(r.result?.isError ?? false, false);
        }
        emptyLat[k][op] = { med: med(times), p95: p95(times) };
      }
      await s.close();
    }

    // 3B. Small file create_entities (300 sequential saves)
    const smallSaveLat = { blood: null, node: null };
    for (const k of ["blood", "node"]) {
      const sf = path.join(tmpDir, `small-save-${k}.jsonl`);
      const s = startServer(specs[k][0], specs[k][1], sf);
      await s.ready();
      const times = [];
      for (let i = 0; i < 300; i++) {
        const t = performance.now();
        const r = await s.call("create_entities", {
          entities: [{ name: `n${i}`, entityType: "t", observations: ["x"] }],
        });
        times.push(performance.now() - t);
        assert.equal(r.result?.isError ?? false, false);
      }
      smallSaveLat[k] = { med: med(times), p95: p95(times) };
      await s.close();
    }

    // 4. Synthetic 5 MB file latency per call (20 calls each)
    const bigFile = path.join(tmpDir, "big5mb.jsonl");
    const bigLines = [];
    const obsChunk = "Synthetic observation text for performance measurement across five megabytes. ".repeat(5);
    let totalBytes = 0;
    let idx = 0;
    while (totalBytes < 5 * 1024 * 1024) {
      const line = JSON.stringify({
        type: "entity",
        name: `Entity_${idx}`,
        entityType: idx % 5 === 0 ? "Service" : "Note",
        observations: [obsChunk, `tag_${idx}`],
      });
      bigLines.push(line);
      totalBytes += Buffer.byteLength(line, "utf8") + 1;
      idx++;
    }
    const bigContent = bigLines.join("\n") + "\n";

    const bigLat = { blood: {}, node: {} };
    for (const k of ["blood", "node"]) {
      const bf = path.join(tmpDir, `big-${k}.jsonl`);
      fs.writeFileSync(bf, bigContent, "utf8");
      const s = startServer(specs[k][0], specs[k][1], bf);
      await s.ready();
      for (const [op, tool, args] of [
        ["read_graph(obs=0)", "read_graph", { observationLimit: 0 }],
        ["search(lim=10, early)", "search_nodes", { query: "Note", limit: 10 }],
        ["search(full, 1 hit end)", "search_nodes", { query: `tag_${idx - 1}` }],
        ["search(full, no hit)", "search_nodes", { query: "zzzz_no_match" }],
        ["open_nodes(1)", "open_nodes", { names: ["Entity_42"] }],
        ["add_observations", "add_observations", { observations: [{ entityName: "Entity_42", contents: ["new_note"] }] }],
      ]) {
        const times = [];
        const runs = op === "add_observations" ? 10 : 20;
        for (let i = 0; i < runs; i++) {
          const callArgs =
            op === "add_observations"
              ? { observations: [{ entityName: "Entity_42", contents: [`new_note_${i}`] }] }
              : args;
          const t = performance.now();
          const r = await s.call(tool, callArgs);
          times.push(performance.now() - t);
          assert.equal(r.result?.isError ?? false, false);
        }
        bigLat[k][op] = { med: med(times), p95: p95(times) };
      }
      await s.close();
    }

    console.log("=== STARTUP & MEMORY (private MiB, whole tree minus conhost, creation-time checked) ===");
    for (const k of idleKinds) {
      const afterStr = after5kMiB[k]
        ? `${after5kMiB[k].mem.toFixed(2)} MiB (5000 calls in ${(after5kMiB[k].ms / 1000).toFixed(2)}s; procs=[${after5kMiB[k].procs}])`
        : "n/a";
      console.log(
        `${k.padEnd(6)} | ready median ${med(readyMs[k]).toFixed(1)} ms (${readyMs[k].map((x) => x.toFixed(0)).join("/")}) | waiting median ${med(idleMiB[k]).toFixed(2)} MiB (procs0=[${idleProcLogs[k][0]}]) | after 5000 calls: ${afterStr}`
      );
    }
    console.log("=== EMPTY FILE LATENCY (median / p95 ms, 50 calls) ===");
    for (const op of Object.keys(emptyLat.blood)) {
      console.log(
        `${op.padEnd(22)} | blood ${emptyLat.blood[op].med.toFixed(2)} / ${emptyLat.blood[op].p95.toFixed(2)} ms | node ${emptyLat.node[op].med.toFixed(2)} / ${emptyLat.node[op].p95.toFixed(2)} ms`
      );
    }
    console.log("=== SMALL FILE SAVE LATENCY (median / p95 ms, 300 create_entities) ===");
    console.log(
      `${"create_entities".padEnd(22)} | blood ${smallSaveLat.blood.med.toFixed(2)} / ${smallSaveLat.blood.p95.toFixed(2)} ms | node ${smallSaveLat.node.med.toFixed(2)} / ${smallSaveLat.node.p95.toFixed(2)} ms`
    );
    console.log(`=== 5 MB FILE LATENCY (${(Buffer.byteLength(bigContent) / 1048576).toFixed(2)} MiB, ${idx} entities) ===`);
    for (const op of Object.keys(bigLat.blood)) {
      console.log(
        `${op.padEnd(22)} | blood ${bigLat.blood[op].med.toFixed(2)} / ${bigLat.blood[op].p95.toFixed(2)} ms | node ${bigLat.node[op].med.toFixed(2)} / ${bigLat.node[op].p95.toFixed(2)} ms`
      );
    }
  } finally {
    await Promise.all(idleProcs.map((x) => x.s.close()));
  }
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
