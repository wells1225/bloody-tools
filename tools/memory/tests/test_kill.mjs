// Test 4: Kill writer mid-save >= 50 times at random moments; verify atomic old-or-new state
// and immediate dead-PID recovery without waiting 30s; plus 30s rule for another computer's lock.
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

function startServer(cmd, args, filePath) {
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
    for (const [, w] of waiters) w.reject(new Error(`exited (${code}) stderr=${stderr}`));
    waiters.clear();
  });
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => reject(new Error(`timeout on ${method}. stderr=${stderr}`)), 15_000);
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
    async init() {
      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "kill", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    },
    call: (name, argumentsObj) => ask("tools/call", { name, arguments: argumentsObj }),
    sendNoWait(name, argumentsObj) {
      const id = ++nextId;
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method: "tools/call", params: { name, arguments: argumentsObj } }) + "\n");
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
    async hardKill() {
      if (p.exitCode === null && p.signalCode === null) {
        p.kill("SIGKILL");
      }
      await new Promise((r) => {
        if (p.exitCode !== null || p.signalCode !== null) return r();
        p.once("close", r);
      });
    },
  };
}

function makeRng(seed) {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function parseJsonlNames(filePath) {
  const txt = fs.readFileSync(filePath, "utf8");
  const lines = txt.split("\n").filter((l) => l.trim() !== "");
  const names = [];
  for (const line of lines) {
    const obj = JSON.parse(line); // throws if truncated/corrupt!
    assert.equal(obj.type, "entity");
    names.push(obj.name);
  }
  return names;
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "brisk-kill-"));
const memFile = path.join(tmpDir, "kill.jsonl");

try {
  // Seed ~150 KB file so saves take several ms and mid-save kills hit real I/O windows
  const seedLines = [];
  const payload = "P".repeat(900);
  for (let i = 0; i < 150; i++) {
    seedLines.push(JSON.stringify({ type: "entity", name: `seed_${i}`, entityType: "seed", observations: [payload] }));
  }
  fs.writeFileSync(memFile, seedLines.join("\n") + "\n", "utf8");

  const rng = makeRng(987654321);
  const KILLS = 55;
  let keptOld = 0;
  let landedNew = 0;
  let lockSeenLeftBehind = 0;
  let maxRecoverMs = 0;

  for (let i = 0; i < KILLS; i++) {
    const beforeNames = parseJsonlNames(memFile);
    const victimName = `kill_${i}`;

    const victim = startServer(binPath, [], memFile);
    await victim.init();
    // Send a write and hard-kill at a random moment (0..18 ms) during load/temp-write/sync/rename
    victim.sendNoWait("create_entities", {
      entities: [{ name: victimName, entityType: "kill", observations: [payload, `iter_${i}`] }],
    });
    const delayMs = Math.floor(rng() * 18);
    if (delayMs > 0) await new Promise((r) => setTimeout(r, delayMs));
    await victim.hardKill();

    // Check file atomicity: MUST be valid JSONL and EITHER old OR old + victimName!
    const afterNames = parseJsonlNames(memFile);
    const isOld = afterNames.length === beforeNames.length && afterNames.every((v, idx) => v === beforeNames[idx]);
    const isNew =
      afterNames.length === beforeNames.length + 1 &&
      afterNames.slice(0, beforeNames.length).every((v, idx) => v === beforeNames[idx]) &&
      afterNames[afterNames.length - 1] === victimName;
    assert(isOld || isNew, `Iter ${i}: file neither old nor new! before=${beforeNames.length} after=${afterNames.length}`);
    if (isOld) keptOld++;
    else landedNew++;

    if (fs.existsSync(`${memFile}.lock`)) lockSeenLeftBehind++;

    // Next writer (alternating Blood and Official!) must continue immediately without waiting 30s
    const t0 = Date.now();
    const useBlood = i % 2 === 0;
    const next = useBlood ? startServer(binPath, [], memFile) : startServer(process.execPath, [officialPath], memFile);
    await next.init();
    const recName = `recover_${i}`;
    let res;
    try {
      res = await next.call("create_entities", {
        entities: [{ name: recName, entityType: "recover", observations: ["ok"] }],
      });
    } catch (err) {
      const files = fs.readdirSync(tmpDir).map((f) => {
        const fp = path.join(tmpDir, f);
        return f.endsWith(".lock") || f.endsWith(".break") || f.endsWith(".stale")
          ? `${f}=${JSON.stringify(fs.readFileSync(fp, "utf8"))}`
          : f;
      });
      throw new Error(`Iter ${i} (${useBlood ? "blood" : "official"}) failed: ${err.message}; files=${files.join("; ")}`);
    }
    const recMs = Date.now() - t0;
    if (recMs > maxRecoverMs) maxRecoverMs = recMs;
    assert.equal(res.result?.isError ?? false, false, `Iter ${i}: recovery writer failed: ${JSON.stringify(res)}`);
    assert(recMs < 5000, `Iter ${i}: recovery took ${recMs} ms (should not wait 30s!)`);
    await next.close();

    // Note: a killed writer may leave an orphan *.tmp file that was never renamed; clean up only to check lock/break/stale cleanliness
    assert(!fs.existsSync(`${memFile}.lock`), `Iter ${i}: .lock left after recovery`);
    assert(!fs.existsSync(`${memFile}.lock.break`), `Iter ${i}: .break left after recovery`);
  }

  // Test the 30-second rule for a lock from another computer once (using mtime in the past, NOT waiting 30s)
  {
    const otherFile = path.join(tmpDir, "other-host.jsonl");
    const otherLock = `${otherFile}.lock`;
    fs.writeFileSync(otherFile, JSON.stringify({ type: "entity", name: "Base", entityType: "T", observations: [] }) + "\n");
    fs.writeFileSync(
      otherLock,
      JSON.stringify({ pid: 99999999, hostname: "another-machine-remote", token: "abcdef0123456789abcdef0123456789" })
    );
    // Set mtime 35 seconds in the past
    const past = new Date(Date.now() - 35_000);
    fs.utimesSync(otherLock, past, past);

    const t0 = Date.now();
    const s = startServer(binPath, [], otherFile);
    await s.init();
    const res = await s.call("create_entities", {
      entities: [{ name: "AfterRemoteStale", entityType: "T", observations: ["taken"] }],
    });
    const ms = Date.now() - t0;
    assert.equal(res.result?.isError ?? false, false, `Failed breaking 35s-old remote lock: ${JSON.stringify(res)}`);
    assert(ms < 5000, `Breaking 35s-old remote lock took ${ms} ms`);
    await s.close();
    assert(!fs.existsSync(otherLock), "Remote stale lock left behind");
    assert(!fs.existsSync(`${otherLock}.break`), "Remote stale guard left behind");
    console.log(`PASS REMOTE 30s RULE: 35s-old other-host lock broken immediately in ${ms} ms`);
  }

  console.log(
    `KILL TEST PASS: ${KILLS}/${KILLS} mid-save kills atomic (old=${keptOld}, new=${landedNew}, dead-locks-taken-over=${lockSeenLeftBehind}, max_recover_ms=${maxRecoverMs})`
  );
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
