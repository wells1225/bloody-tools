// Standalone proof of tools/memory/lock.blood against @modelcontextprotocol/server-memory 2.2.4 withFileLock.
// Uses the separate bloody-tools-memory-lock-test binary and verifies the shipped bloody-tools-memory binary has no --lock-test flag.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { ensureOfficialMemory224 } from "./official_helper.mjs";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  if (idx >= 0 && idx + 1 < process.argv.length) return process.argv[idx + 1];
  return undefined;
}

const binPath = path.resolve(argValue("--bin") ?? process.env.BLOODY_TOOLS_LOCK_TEST_BIN ?? "target/bloody-tools-memory-lock-test.exe");
const shippedBinPath = path.resolve(argValue("--shipped") ?? process.env.BLOODY_TOOLS_MEMORY_BIN ?? "target/bloody-tools-memory.exe");
const officialPath = ensureOfficialMemory224(argValue("--official") ?? process.env.OFFICIAL_MEMORY_JS);
assert(fs.existsSync(binPath), `Missing lock-test binary: ${binPath}`);

const official = await import(pathToFileURL(officialPath).href);
const { withFileLock } = official;
assert.equal(typeof withFileLock, "function", "Official index.js must export withFileLock");

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-lock-test-"));

function runProc(cmd, args, opts = {}) {
  return new Promise((resolve, reject) => {
    const p = spawn(cmd, args, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true, ...opts });
    let stdout = "";
    let stderr = "";
    p.stdout.setEncoding("utf8").on("data", (d) => (stdout += d));
    p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
    p.on("error", reject);
    p.on("close", (code, signal) => resolve({ code, signal, stdout, stderr }));
  });
}

function spawnUntilLine(cmd, args, matchPrefix) {
  return new Promise((resolve, reject) => {
    const p = spawn(cmd, args, { stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
    let stdout = "";
    let stderr = "";
    let resolved = false;
    const timer = setTimeout(() => {
      if (!resolved) {
        p.kill("SIGKILL");
        reject(new Error(`Timed out waiting for "${matchPrefix}" from ${cmd}. stdout=${stdout} stderr=${stderr}`));
      }
    }, 10_000);
    p.stdout.setEncoding("utf8").on("data", (d) => {
      stdout += d;
      for (const line of stdout.split(/\r?\n/)) {
        if (!resolved && line.startsWith(matchPrefix)) {
          resolved = true;
          clearTimeout(timer);
          resolve({ proc: p, line, getStderr: () => stderr });
        }
      }
    });
    p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
    p.on("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });
    p.on("close", (code) => {
      if (!resolved) {
        clearTimeout(timer);
        reject(new Error(`Exited (${code}) before "${matchPrefix}". stdout=${stdout} stderr=${stderr}`));
      }
    });
  });
}

function waitClose(proc) {
  if (proc.exitCode !== null || proc.signalCode !== null) return Promise.resolve();
  return new Promise((r) => proc.once("close", r));
}

function assertCleanDir(dir, allowedNames = []) {
  const allowed = new Set(allowedNames);
  const leftovers = fs.readdirSync(dir).filter((f) => !allowed.has(f));
  assert.deepEqual(leftovers, [], `Unexpected leftover lock/temp files in ${dir}: ${leftovers.join(", ")}`);
}

const nodeWorkerScript = path.join(tmpDir, "node-worker.mjs");
fs.writeFileSync(
  nodeWorkerScript,
  `import fs from "node:fs";
import { pathToFileURL } from "node:url";
const { withFileLock } = await import(pathToFileURL(process.argv[2]).href);
const mode = process.argv[3];
const target = process.argv[4];
if (mode === "hold") {
  const holdMs = Number(process.argv[5] ?? "500");
  const staleMs = Number(process.argv[6] ?? "30000");
  await withFileLock(target, async () => {
    process.stdout.write("LOCKED " + process.pid + "\\n");
    await new Promise((r) => setTimeout(r, holdMs));
    process.stdout.write("RELEASING\\n");
  }, { staleMs, timeoutMs: 60000, retryMs: 10 });
} else if (mode === "increment") {
  const count = Number(process.argv[5] ?? "25");
  const lockPath = target + ".lock";
  for (let i = 0; i < count; i++) {
    await withFileLock(lockPath, async () => {
      const cur = fs.existsSync(target) ? Number(fs.readFileSync(target, "utf8").trim() || "0") : 0;
      fs.writeFileSync(target, String(cur + 1) + "\\n");
    }, { staleMs: 30000, timeoutMs: 60000, retryMs: 5 });
  }
}
`,
  "utf8"
);

try {
  // Test 0: Shipped bloody-tools-memory binary does NOT contain --lock-test
  if (fs.existsSync(shippedBinPath)) {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t0-shipped-"));
    const lockPath = path.join(sub, "should-not-exist.lock");
    const env = { ...process.env };
    delete env.MEMORY_FILE_PATH;
    const res = await runProc(shippedBinPath, ["--lock-test", "hold", lockPath, "10"], { env });
    assert.notEqual(res.code, 0, "Shipped binary unexpectedly succeeded with --lock-test");
    assert(!fs.existsSync(lockPath), "Shipped binary created a lock file via --lock-test!");
    assertCleanDir(sub);
    console.log("PASS 0: Shipped bloody-tools-memory binary excludes lock-test harness");
  }

  // Test 1: Lock mtime refresh on this OS
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t1-refresh-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    const res = await runProc(binPath, ["refresh", lockPath, "150"]);
    assert.equal(res.code, 0, `refresh failed: ${res.stderr}`);
    assert(res.stdout.includes("ok=true") && res.stdout.includes("advanced=true"), `refresh did not advance mtime: ${res.stdout}`);
    assertCleanDir(sub);
    console.log("PASS 1: refresh_lock advances mtime:", res.stdout.trim());
  }

  // Test 2: Mutual exclusion (2 Blood + 2 Official Node workers, 25 increments each = 100)
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t2-turns-"));
    const dataPath = path.join(sub, "counter.txt");
    fs.writeFileSync(dataPath, "0\n");
    const t0 = Date.now();
    const results = await Promise.all([
      runProc(binPath, ["increment", dataPath, "25"]),
      runProc(binPath, ["increment", dataPath, "25"]),
      runProc(process.execPath, [nodeWorkerScript, officialPath, "increment", dataPath, "25"]),
      runProc(process.execPath, [nodeWorkerScript, officialPath, "increment", dataPath, "25"]),
    ]);
    for (const r of results) {
      assert.equal(r.code, 0, `worker failed: stdout=${r.stdout} stderr=${r.stderr}`);
    }
    const finalCount = Number(fs.readFileSync(dataPath, "utf8").trim());
    assert.equal(finalCount, 100, `Expected 100 increments, got ${finalCount}`);
    assertCleanDir(sub, ["counter.txt"]);
    console.log(`PASS 2: 2 Blood + 2 Official workers took turns cleanly: count=${finalCount}/100 in ${Date.now() - t0} ms`);
  }

  // Test 3A: Live Blood lock respected by Official withFileLock
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t3a-live-blood-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    const { proc } = await spawnUntilLine(binPath, ["hold", lockPath, "600"], "LOCKED ");
    const t0 = Date.now();
    let waitedMs = 0;
    await withFileLock(
      lockPath,
      async () => {
        waitedMs = Date.now() - t0;
      },
      { staleMs: 30_000, timeoutMs: 10_000, retryMs: 10 }
    );
    await waitClose(proc);
    assert(waitedMs >= 400, `Official did not wait for live Blood lock: waited ${waitedMs} ms`);
    assertCleanDir(sub);
    console.log(`PASS 3A: Official respected live Blood lock (waited ${waitedMs} ms)`);
  }

  // Test 3B: Live Official lock respected by Blood
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t3b-live-node-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    const { proc } = await spawnUntilLine(
      process.execPath,
      [nodeWorkerScript, officialPath, "hold", lockPath, "600"],
      "LOCKED "
    );
    const t0 = Date.now();
    const res = await runProc(binPath, ["hold", lockPath, "10", "30000", "10000"]);
    const waitedMs = Date.now() - t0;
    await waitClose(proc);
    assert.equal(res.code, 0, `Blood failed waiting for live official lock: ${res.stderr}`);
    assert(waitedMs >= 400, `Blood did not wait for live official lock: waited ${waitedMs} ms`);
    assertCleanDir(sub);
    console.log(`PASS 3B: Blood respected live Official lock (waited ${waitedMs} ms)`);
  }

  // Test 4A: Killed Blood holder -> Official breaks at once (no 30s wait)
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t4a-kill-blood-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    const { proc, line } = await spawnUntilLine(binPath, ["hold", lockPath, "20000"], "LOCKED ");
    const lockJson = JSON.parse(fs.readFileSync(lockPath, "utf8"));
    assert.equal(lockJson.pid, proc.pid, `Blood lock PID ${lockJson.pid} != child PID ${proc.pid}`);
    assert.equal(lockJson.hostname, os.hostname(), `Blood lock hostname mismatch`);
    proc.kill("SIGKILL");
    await waitClose(proc);
    const t0 = Date.now();
    let acquiredMs = 0;
    await withFileLock(
      lockPath,
      async () => {
        acquiredMs = Date.now() - t0;
      },
      { staleMs: 30_000, timeoutMs: 10_000, retryMs: 10 }
    );
    assert(acquiredMs < 3000, `Official took too long to break dead Blood lock: ${acquiredMs} ms`);
    assertCleanDir(sub);
    console.log(`PASS 4A: Killed Blood lock (${line.trim()}) broken immediately by Official in ${acquiredMs} ms`);
  }

  // Test 4B: Killed Official holder -> Blood breaks at once (no 30s wait)
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t4b-kill-node-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    const { proc, line } = await spawnUntilLine(
      process.execPath,
      [nodeWorkerScript, officialPath, "hold", lockPath, "20000"],
      "LOCKED "
    );
    proc.kill("SIGKILL");
    await waitClose(proc);
    const t0 = Date.now();
    const res = await runProc(binPath, ["hold", lockPath, "10", "30000", "10000"]);
    const acquiredMs = Date.now() - t0;
    assert.equal(res.code, 0, `Blood failed breaking dead Official lock: ${res.stderr}`);
    assert(acquiredMs < 3000, `Blood took too long to break dead Official lock: ${acquiredMs} ms`);
    assertCleanDir(sub);
    console.log(`PASS 4B: Killed Official lock (${line.trim()}) broken immediately by Blood in ${acquiredMs} ms`);
  }

  // Test 5: Other-host lock respects 30s staleness (fresh refused, mtime > 30s broken)
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t5-other-host-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    fs.writeFileSync(
      lockPath,
      JSON.stringify({ pid: 99999999, hostname: "remote-host-invalid", token: "00112233445566778899aabbccddeeff" })
    );
    const freshRes = await runProc(binPath, ["hold", lockPath, "10", "30000", "250"]);
    assert.notEqual(freshRes.code, 0, "Blood broke a fresh other-host lock!");
    const past = new Date(Date.now() - 35_000);
    fs.utimesSync(lockPath, past, past);
    const t0 = Date.now();
    const staleRes = await runProc(binPath, ["hold", lockPath, "10", "30000", "5000"]);
    const ms = Date.now() - t0;
    assert.equal(staleRes.code, 0, `Blood failed breaking 35s-old other-host lock: ${staleRes.stderr}`);
    assert(ms < 3000, `Breaking 35s-old other-host lock took ${ms} ms`);
    assertCleanDir(sub);
    console.log(`PASS 5: Other-host lock respected when fresh, broken when >30s old in ${ms} ms`);
  }

  // Test 6: Crash-left .break guard (>30s old) cleared safely
  {
    const sub = fs.mkdtempSync(path.join(tmpDir, "t6-crash-guard-"));
    const lockPath = path.join(sub, "m.jsonl.lock");
    const guardPath = `${lockPath}.break`;
    fs.writeFileSync(
      lockPath,
      JSON.stringify({ pid: 99999999, hostname: os.hostname(), token: "deadbeef00000000deadbeef00000000" })
    );
    fs.writeFileSync(guardPath, "");
    const past = new Date(Date.now() - 35_000);
    fs.utimesSync(guardPath, past, past);
    const res = await runProc(binPath, ["hold", lockPath, "10", "30000", "5000"]);
    assert.equal(res.code, 0, `Blood failed clearing crash-left guard: ${res.stderr}`);
    assertCleanDir(sub);
    console.log("PASS 6: Crash-left .break guard cleared and dead lock taken cleanly");
  }

  console.log("ALL LOCK TESTS PASSED (8/8)");
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
