// Edge-case, memory-retention, and performance tests for brisk-thinking vs official 2.2.2:
// 1. Closed stdout while replies are pending -> clean exit 0
// 2. Unread stderr for 3,000 calls (with bad MAX_THOUGHT_HISTORY warning) -> all 3,000 answer
// 3. Oversized message (> 10 MiB) -> -32600 error, server continues answering
// 4. Broken JSON line -> -32700 parse error, server continues answering
// 5. Stdin closed mid-line (no trailing newline) -> clean exit 0
// 6. 1,500 thoughts with 100 KB text each (~150 MB total) -> memory stays flat (text never stored)
// 7. Alternating ready time, idle memory (10 s), and 5,000-call latency & memory vs official plain node
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { ensureOfficialThinking222 } from "./official_helper.mjs";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const defaultBin = process.platform === "win32" ? "target/brisk-thinking.exe" : "target/brisk-thinking-linux-generic";
const binPath = path.resolve(argValue("--bin") ?? process.env.BRISK_THINKING_BIN ?? defaultBin);
const officialPath = ensureOfficialThinking222(argValue("--official") ?? process.env.OFFICIAL_THINKING_JS);
assert(fs.existsSync(binPath), `Missing brisk-thinking binary: ${binPath}`);

function privateMemoryMiB(pid) {
  if (process.platform === "win32") {
    const out = execFileSync(
      "powershell",
      [
        "-NoProfile",
        "-Command",
        `$all = Get-CimInstance Win32_Process; $seen = New-Object System.Collections.Generic.HashSet[int]; $q = New-Object System.Collections.Generic.Queue[int]; [void]$seen.Add(${pid}); $q.Enqueue(${pid}); while ($q.Count -gt 0) { $cur = $q.Dequeue(); foreach ($p in $all) { if ($p.ParentProcessId -eq $cur -and $p.Name -ne 'conhost.exe' -and $seen.Add([int]$p.ProcessId)) { $q.Enqueue([int]$p.ProcessId) } } }; $sum = 0L; foreach ($id in $seen) { $proc = Get-Process -Id $id -ErrorAction SilentlyContinue; if ($proc) { $sum += $proc.PrivateMemorySize64 } }; [Console]::WriteLine($sum)`,
      ],
      { encoding: "utf8", windowsHide: true }
    ).trim();
    return Number(out) / (1024 * 1024);
  }
  if (process.platform === "linux") {
    const txt = fs.readFileSync(`/proc/${pid}/smaps_rollup`, "utf8");
    const kb = (k) => [...txt.matchAll(new RegExp(`^${k}:\\s+(\\d+)`, "gm"))].reduce((n, m) => n + +m[1], 0);
    return (kb("Private_Clean") + kb("Private_Dirty")) / 1024;
  }
  const rssKb = Number(execFileSync("ps", ["-o", "rss=", "-p", String(pid)], { encoding: "utf8" }).trim());
  return rssKb / 1024;
}

function median(arr) {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
}

function p95(arr) {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor(s.length * 0.95))];
}

function startClient(cmd, args, env = {}, pauseStderr = false) {
  const p = spawn(cmd, args, {
    env: { ...process.env, ...env },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
  if (pauseStderr) p.stderr.pause();
  else p.stderr.resume();
  p.stdin.on("error", () => {});
  let buf = "";
  const waiters = new Map();
  const unsolicited = [];
  let nextId = 0;
  p.stdout.setEncoding("utf8").on("data", (chunk) => {
    buf += chunk;
    let nl;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      if (!line.trim()) continue;
      const msg = JSON.parse(line);
      if (msg.id !== undefined && msg.id !== null && waiters.has(msg.id)) {
        const w = waiters.get(msg.id);
        waiters.delete(msg.id);
        w.resolve(msg);
      } else {
        unsolicited.push(msg);
      }
    }
  });
  p.on("close", (code, sig) => {
    for (const [, w] of waiters) w.reject(new Error(`closed early code=${code} sig=${sig}`));
    waiters.clear();
  });
  const ask = (method, params = {}, timeoutMs = 15_000) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => {
        waiters.delete(id);
        reject(new Error(`timeout on ${method} id=${id}`));
      }, timeoutMs);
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
    proc: p,
    unsolicited,
    ask,
    call: (argsObj) => ask("tools/call", { name: "sequentialthinking", arguments: argsObj }),
    async init() {
      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "edge", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    },
    async close() {
      p.stdin.end();
      await new Promise((r) => {
        if (p.exitCode !== null || p.signalCode !== null) return r();
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          r();
        }, 2000);
        t.unref();
        p.once("close", () => {
          clearTimeout(t);
          r();
        });
      });
    },
  };
}

let edgePassed = 0;

// 1. Closed stdout while replies are pending -> clean exit 0
{
  const p = spawn(binPath, [], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
  p.stderr.resume();
  p.stdin.on("error", () => {});
  let initBuf = "";
  await new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error("closed-stdout init timeout")), 5000);
    t.unref();
    const onData = (d) => {
      initBuf += d;
      if (initBuf.includes("\n")) {
        clearTimeout(t);
        p.stdout.off("data", onData);
        resolve();
      }
    };
    p.stdout.setEncoding("utf8").on("data", onData);
    p.stdin.write(
      JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "t", version: "1" } },
      }) + "\n"
    );
  });
  p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

  const exited = new Promise((resolve) => {
    const t = setTimeout(() => {
      p.kill("SIGKILL");
      resolve({ timedOut: true, code: null, signal: "SIGKILL" });
    }, 5000);
    t.unref();
    p.once("close", (code, signal) => {
      clearTimeout(t);
      resolve({ timedOut: false, code, signal });
    });
  });

  // Queue 500 replies (~100 KiB) with stdin open and destroy stdout immediately.
  const batch =
    Array.from({ length: 500 }, (_, i) =>
      JSON.stringify({
        jsonrpc: "2.0",
        id: 10 + i,
        method: "tools/call",
        params: {
          name: "sequentialthinking",
          arguments: { thought: "x", nextThoughtNeeded: true, thoughtNumber: i + 1, totalThoughts: 500, branchFromThought: 1, branchId: `b${i}` },
        },
      })
    ).join("\n") + "\n";
  p.stdin.write(batch);
  p.stdout.destroy();

  const ex = await exited;
  p.stdin.destroy();
  assert.equal(ex.timedOut, false, "Hung on closed stdout");
  assert.equal(ex.signal, null, `Terminated by signal ${ex.signal}`);
  assert.equal(ex.code, 0, `Expected exit 0 on closed stdout, got ${ex.code}`);
  edgePassed++;
  console.log("PASS 1: Closed stdout with pending replies exited cleanly (code=0)");
}

// 2. Unread stderr for 3,000 calls (even with invalid MAX_THOUGHT_HISTORY warning)
{
  const s = startClient(binPath, [], { MAX_THOUGHT_HISTORY: "bad-value" }, true);
  await s.init();
  for (let i = 1; i <= 3000; i++) {
    const r = await s.call({ thought: `t-${i}`, nextThoughtNeeded: i < 3000, thoughtNumber: i, totalThoughts: 3000 });
    assert.equal(r.result?.isError ?? false, false, `call ${i} failed`);
  }
  await s.close();
  edgePassed++;
  console.log("PASS 2: Unread stderr handled 3,000 sequential calls cleanly");
}

// 3. Oversized message (> 10 MiB) -> -32600 error and server keeps answering
{
  const s = startClient(binPath, []);
  await s.init();
  const huge = "A".repeat(10 * 1024 * 1024 + 4096);
  s.proc.stdin.write(
    `{"jsonrpc":"2.0","id":777,"method":"tools/call","params":{"name":"sequentialthinking","arguments":{"thought":"${huge}","nextThoughtNeeded":true,"thoughtNumber":1,"totalThoughts":2}}}\n`
  );
  const after = await s.call({ thought: "still alive", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 });
  assert.equal(after.result?.isError ?? false, false);
  assert.equal(after.result?.structuredContent?.thoughtHistoryLength, 1);
  assert(
    s.unsolicited.some((m) => m.error?.code === -32600),
    `Expected -32600 oversized error, got ${JSON.stringify(s.unsolicited)}`
  );
  await s.close();
  edgePassed++;
  console.log("PASS 3: Message over 10 MiB returned -32600 and server kept answering");
}

// 4. Broken JSON line -> -32700 parse error and server keeps answering
{
  const s = startClient(binPath, []);
  await s.init();
  s.proc.stdin.write("{not valid json at all\n");
  const after = await s.call({ thought: "after broken", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 });
  assert.equal(after.result?.isError ?? false, false);
  assert(
    s.unsolicited.some((m) => m.error?.code === -32700),
    `Expected -32700 parse error, got ${JSON.stringify(s.unsolicited)}`
  );
  await s.close();
  edgePassed++;
  console.log("PASS 4: Broken JSON line returned -32700 and server kept answering");
}

// 5. Stdin closed mid-line -> clean exit 0 without hanging
{
  const s = startClient(binPath, []);
  await s.init();
  const exited = new Promise((resolve) => {
    const t = setTimeout(() => {
      s.proc.kill("SIGKILL");
      resolve({ timedOut: true, code: null });
    }, 3000);
    t.unref();
    s.proc.once("close", (code) => {
      clearTimeout(t);
      resolve({ timedOut: false, code });
    });
  });
  s.proc.stdin.end('{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"na');
  const ex = await exited;
  assert.equal(ex.timedOut, false, "Hung on truncated mid-line EOF");
  assert.equal(ex.code, 0, `Expected exit 0 on mid-line EOF, got ${ex.code}`);
  edgePassed++;
  console.log("PASS 5: Stdin closed mid-line exited cleanly (code=0)");
}

// 6. 1,500 thoughts with 100 KB text each (~150 MB total text) -> memory must not grow with text
{
  const s = startClient(binPath, []);
  await s.init();
  const memBefore = privateMemoryMiB(s.proc.pid);
  const bigThought = "T".repeat(100 * 1024);
  let last;
  for (let i = 1; i <= 1500; i++) {
    last = await s.call({
      thought: bigThought,
      nextThoughtNeeded: i < 1500,
      thoughtNumber: i,
      totalThoughts: 1500,
      branchFromThought: 1,
      branchId: `b${i % 5}`,
    });
    assert.equal(last.result?.isError ?? false, false);
  }
  assert.equal(last.result.structuredContent.thoughtHistoryLength, 1000);
  assert.deepEqual(last.result.structuredContent.branches, ["b1", "b2", "b3", "b4", "b0"]);
  const memAfter = privateMemoryMiB(s.proc.pid);
  await s.close();
  assert(
    memAfter < 25,
    `Memory grew with thought text: before=${memBefore.toFixed(2)} MiB, after 150 MB of text=${memAfter.toFixed(2)} MiB`
  );
  edgePassed++;
  console.log(
    `PASS 6: 1,500 thoughts x 100 KB (150 MB total text) kept memory flat: before=${memBefore.toFixed(2)} MiB, after=${memAfter.toFixed(2)} MiB`
  );
}

console.log(`EDGE TESTS PASSED (${edgePassed}/6)`);

// 7. Performance & memory benchmark taking turns (brisk-thinking vs official plain node)
{
  const servers = [
    { name: "brisk-thinking", cmd: binPath, args: [], env: {} },
    { name: "official-node", cmd: process.execPath, args: [officialPath], env: { DISABLE_THOUGHT_LOGGING: "true" } },
  ];
  const readyMs = { "brisk-thinking": [], "official-node": [] };
  const idleMiB = { "brisk-thinking": [], "official-node": [] };

  // 3 alternating startup + 10s idle measurements
  for (let round = 0; round < 3; round++) {
    for (const srv of servers) {
      const t0 = performance.now();
      const c = startClient(srv.cmd, srv.args, srv.env);
      await c.init();
      await c.ask("tools/list", {});
      readyMs[srv.name].push(performance.now() - t0);
      await new Promise((r) => setTimeout(r, round === 0 ? 10_000 : 1500));
      idleMiB[srv.name].push(privateMemoryMiB(c.proc.pid));
      await c.close();
    }
  }

  // 5,000 calls latency & post-5,000 memory
  const perfRes = {};
  for (const srv of servers) {
    const c = startClient(srv.cmd, srv.args, srv.env);
    await c.init();
    const lats = [];
    const tAll0 = performance.now();
    for (let i = 1; i <= 5000; i++) {
      const t0 = performance.now();
      const r = await c.call({
        thought: `step ${i}`,
        nextThoughtNeeded: i < 5000,
        thoughtNumber: i,
        totalThoughts: 5000,
        ...(i % 7 === 0 ? { branchFromThought: 1, branchId: `br-${i % 13}` } : {}),
      });
      lats.push(performance.now() - t0);
      assert.equal(r.result?.isError ?? false, false);
    }
    const totalSec = (performance.now() - tAll0) / 1000;
    const afterMiB = privateMemoryMiB(c.proc.pid);
    await c.close();
    perfRes[srv.name] = {
      readyMed: median(readyMs[srv.name]),
      idle10s: idleMiB[srv.name][0],
      idleMed: median(idleMiB[srv.name]),
      after5kMiB: afterMiB,
      total5kSec: totalSec,
      callMed: median(lats),
      callP95: p95(lats),
    };
  }

  console.log("=== THINKING PERFORMANCE & MEMORY ===");
  for (const name of ["brisk-thinking", "official-node"]) {
    const r = perfRes[name];
    console.log(
      `${name.padEnd(15)} | ready ${r.readyMed.toFixed(1)} ms | idle(10s) ${r.idle10s.toFixed(2)} MiB (med ${r.idleMed.toFixed(2)}) | 5000 calls: ${r.total5kSec.toFixed(2)} s, call med/p95 ${r.callMed.toFixed(3)}/${r.callP95.toFixed(3)} ms | after 5000: ${r.after5kMiB.toFixed(2)} MiB`
    );
  }
}
