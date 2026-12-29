// Test 5: Private memory (waiting and after 5,000 calls), startup time, and latency per call
// on an empty file and on a synthetic 5 MB file, comparing brisk-memory vs official (plain node & npx).
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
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
const npxCli = path.join(path.dirname(process.execPath), "node_modules", "npm", "bin", "npx-cli.js");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const med = (arr) => {
  const s = [...arr].sort((a, b) => a - b);
  return s[s.length >> 1];
};
const p95 = (arr) => {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor(s.length * 0.95))];
};

function measurePrivateMiB(pids) {
  const rows = JSON.parse(
    execFileSync(
      "powershell",
      [
        "-NoProfile",
        "-Command",
        "Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,PrivatePageCount,Name | Select-Object ProcessId,ParentProcessId,PrivatePageCount,Name | ConvertTo-Json -Compress",
      ],
      { encoding: "utf8", maxBuffer: 1e8, windowsHide: true }
    )
  );
  return pids.map((rootPid) => {
    const tree = new Set([rootPid]);
    for (let prev = -1; prev !== tree.size; ) {
      prev = tree.size;
      for (const r of rows) if (tree.has(r.ParentProcessId)) tree.add(r.ProcessId);
    }
    const members = rows.filter((r) => tree.has(r.ProcessId) && r.Name !== "conhost.exe");
    return members.reduce((acc, r) => acc + Number(r.PrivatePageCount), 0) / 1048576;
  });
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
      await sleep(300);
      if (p.exitCode === null) {
        try {
          execFileSync("taskkill", ["/T", "/F", "/PID", String(p.pid)], { stdio: "ignore", windowsHide: true });
        } catch {}
      }
    },
  };
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "brisk-perf-"));

try {
  // 1. Start time (median of 3) & idle private memory (waiting 10s) for blood, official-node, official-npx
  const specs = {
    blood: [binPath, []],
    node: [process.execPath, [officialPath]],
    npx: [process.execPath, [npxCli, "-y", "@modelcontextprotocol/server-memory@2.2.4"]],
  };

  const readyMs = { blood: [], node: [], npx: [] };
  const idleProcs = [];
  try {
    for (let r = 0; r < 3; r++) {
      for (const k of ["blood", "node", "npx"]) {
        const f = path.join(tmpDir, `idle-${k}-${r}.jsonl`);
        const s = startServer(specs[k][0], specs[k][1], f);
        readyMs[k].push(await s.ready());
        idleProcs.push({ k, s });
      }
    }
    await sleep(10_000);
    const mems = measurePrivateMiB(idleProcs.map((x) => x.s.proc.pid));
    const idleMiB = { blood: [], node: [], npx: [] };
    idleProcs.forEach((x, i) => idleMiB[x.k].push(mems[i]));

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
      const [afterMem] = measurePrivateMiB([target.proc.pid]);
      after5kMiB[k] = { mem: afterMem, ms: dur };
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
        ["search_nodes(lim=10)", "search_nodes", { query: "tag_42", limit: 10 }],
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

    console.log("=== STARTUP & MEMORY (Windows, private MiB, whole tree minus conhost) ===");
    for (const k of ["blood", "node", "npx"]) {
      const afterStr = after5kMiB[k] ? `${after5kMiB[k].mem.toFixed(2)} MiB (5000 calls in ${(after5kMiB[k].ms / 1000).toFixed(2)}s)` : "n/a";
      console.log(
        `${k.padEnd(6)} | ready median ${med(readyMs[k]).toFixed(1)} ms (${readyMs[k].map((x) => x.toFixed(0)).join("/")}) | waiting median ${med(idleMiB[k]).toFixed(2)} MiB | after 5000 calls: ${afterStr}`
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
