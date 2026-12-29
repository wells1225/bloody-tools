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

  // Graceful SIGTERM / SIGINT during saves (Linux and macOS only; Windows has no POSIX SIGTERM/SIGINT delivery)
  if (process.platform === "win32") {
    console.log("SKIP POSIX SIGTERM/SIGINT SAVE TESTS: skipped on Windows (no POSIX SIGTERM/SIGINT signal delivery; run on Linux/macOS)");
  } else {
    const runSignalBigSave = async (sigName, expectedCode, rounds) => {
      const dir = fs.mkdtempSync(path.join(tmpDir, `sig-${sigName.toLowerCase()}-`));
      const f = path.join(dir, "big.jsonl");
      const bigPayload = "Y".repeat(420);
      const baseLines = Array.from({ length: 10900 }, (_, idx) =>
        JSON.stringify({ type: "entity", name: `n${idx}`, entityType: "t", observations: [bigPayload] })
      );
      fs.writeFileSync(f, baseLines.join("\n") + "\n", "utf8");

      let caughtInSave = 0;
      let killedOutside = 0;
      for (let r = 0; r < rounds; r++) {
        const obsTag = `sig_${sigName}_${r}`;
        const p = spawn(binPath, ["--file", f], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
        let buf = "";
        let replies = [];
        p.stdout.setEncoding("utf8").on("data", (chunk) => {
          buf += chunk;
          let nl;
          while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            if (line.trim()) replies.push(JSON.parse(line));
          }
        });
        p.stderr.resume();
        p.stdin.on("error", () => {});

        await new Promise((resolve, reject) => {
          const t = setTimeout(() => reject(new Error(`${sigName} round ${r} init timeout`)), 10_000);
          t.unref();
          const checkInit = () => {
            if (replies.some((m) => m.id === 1)) {
              clearTimeout(t);
              resolve();
            } else {
              setTimeout(checkInit, 2);
            }
          };
          p.stdin.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "initialize",
              params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "sig", version: "1" } },
            }) + "\n"
          );
          checkInit();
        });
        p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

        const exited = new Promise((resolve) => {
          const t = setTimeout(() => {
            p.kill("SIGKILL");
            resolve({ timedOut: true, code: null, signal: "SIGKILL" });
          }, 10_000);
          t.unref();
          p.once("close", (code, signal) => {
            clearTimeout(t);
            resolve({ timedOut: false, code, signal });
          });
        });

        p.stdin.write(
          JSON.stringify({
            jsonrpc: "2.0",
            id: 2,
            method: "tools/call",
            params: { name: "add_observations", arguments: { observations: [{ entityName: "n5", contents: [obsTag] }] } },
          }) + "\n"
        );
        const delayMs = 2 + (r % 14);
        await new Promise((res) => setTimeout(res, delayMs));
        if (p.exitCode === null && p.signalCode === null) {
          p.kill(sigName);
        }
        const ex = await exited;
        assert.equal(ex.timedOut, false, `${sigName} round ${r}: server hung instead of exiting`);
        assert(
          ex.code === expectedCode || ex.signal === sigName,
          `${sigName} round ${r}: unexpected exit code=${ex.code} signal=${ex.signal}`
        );
        if (ex.code === expectedCode) caughtInSave++;
        else killedOutside++;

        const leftovers = fs.readdirSync(dir).filter((n) => n !== "big.jsonl");
        assert.deepEqual(leftovers, [], `${sigName} round ${r}: leftover lock/tmp files: ${leftovers.join(", ")}`);

        const raw = fs.readFileSync(f, "utf8");
        const parsed = raw.split("\n").filter(Boolean).map((l) => JSON.parse(l));
        assert.equal(parsed.length, 10900, `${sigName} round ${r}: truncated file (${parsed.length} lines)`);
        const gotReply = replies.some((m) => m.id === 2 && !m.result?.isError);
        if (ex.code === expectedCode || gotReply) {
          assert(gotReply, `${sigName} round ${r}: exited ${expectedCode} without replying to in-flight save`);
          const n5 = parsed.find((e) => e.name === "n5");
          assert(n5.observations.includes(obsTag), `${sigName} round ${r}: acknowledged observation missing from disk`);
        }
      }
      console.log(`PASS POSIX ${sigName} 5 MiB SAVE (${rounds}/${rounds}, 0 leftovers, caughtInSave=${caughtInSave}, outside=${killedOutside})`);
    };

    await runSignalBigSave("SIGTERM", 143, 12);
    await runSignalBigSave("SIGINT", 130, 12);

    // 40 queued small saves in one write + SIGTERM: no leftover locks/temps, no extra saves after signal
    {
      const rounds = 15;
      let caughtInSave = 0;
      for (let r = 0; r < rounds; r++) {
        const dir = fs.mkdtempSync(path.join(tmpDir, `sig-burst-${r}-`));
        const f = path.join(dir, "burst.jsonl");
        const p = spawn(binPath, ["--file", f], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
        let buf = "";
        let replies = [];
        p.stdout.setEncoding("utf8").on("data", (chunk) => {
          buf += chunk;
          let nl;
          while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            if (line.trim()) replies.push(JSON.parse(line));
          }
        });
        p.stderr.resume();
        p.stdin.on("error", () => {});

        await new Promise((resolve, reject) => {
          const t = setTimeout(() => reject(new Error(`burst round ${r} init timeout`)), 10_000);
          t.unref();
          const checkInit = () => {
            if (replies.some((m) => m.id === 1)) {
              clearTimeout(t);
              resolve();
            } else {
              setTimeout(checkInit, 2);
            }
          };
          p.stdin.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "initialize",
              params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "burst", version: "1" } },
            }) + "\n"
          );
          checkInit();
        });
        p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

        const exited = new Promise((resolve) => {
          const t = setTimeout(() => {
            p.kill("SIGKILL");
            resolve({ timedOut: true, code: null, signal: "SIGKILL" });
          }, 10_000);
          t.unref();
          p.once("close", (code, signal) => {
            clearTimeout(t);
            resolve({ timedOut: false, code, signal });
          });
        });

        const batch = Array.from({ length: 40 }, (_, k) =>
          JSON.stringify({
            jsonrpc: "2.0",
            id: 100 + k,
            method: "tools/call",
            params: { name: "create_entities", arguments: { entities: [{ name: `B_${k}`, entityType: "t", observations: ["x"] }] } },
          })
        ).join("\n") + "\n";
        p.stdin.write(batch);

        await new Promise((res) => setTimeout(res, 3 + (r % 15)));
        if (p.exitCode === null && p.signalCode === null) {
          p.kill("SIGTERM");
        }
        const ex = await exited;
        assert.equal(ex.timedOut, false, `burst round ${r}: server hung`);
        assert(ex.code === 143 || ex.signal === "SIGTERM", `burst round ${r}: unexpected exit code=${ex.code} sig=${ex.signal}`);
        if (ex.code === 143) caughtInSave++;

        const leftovers = fs.readdirSync(dir).filter((n) => n !== "burst.jsonl");
        assert.deepEqual(leftovers, [], `burst round ${r}: leftover lock/tmp files: ${leftovers.join(", ")}`);

        const ackIds = replies.filter((m) => typeof m.id === "number" && m.id >= 100 && !m.result?.isError).map((m) => m.id - 100);
        const savedNames = fs.existsSync(f) ? parseJsonlNames(f) : [];
        for (const k of ackIds) {
          assert(savedNames.includes(`B_${k}`), `burst round ${r}: acknowledged B_${k} missing on disk`);
        }
        if (ex.code === 143) {
          assert.equal(savedNames.length, ackIds.length, `burst round ${r}: started extra save after SIGTERM (${savedNames.length} vs ${ackIds.length})`);
        }
      }
      console.log(`PASS POSIX SIGTERM 40-SAVE BURST (${rounds}/${rounds}, 0 leftovers, caughtInSave=${caughtInSave})`);
    }

    // SIGTERM while waiting for another live process's 20-second lock:
    // must end within 1 second (exit 143), reply nothing was saved, leave other lock untouched and 0 own files.
    {
      const dir = fs.mkdtempSync(path.join(tmpDir, "sig-lock-wait-"));
      const f = path.join(dir, "locked.jsonl");
      const lockPath = `${f}.lock`;
      const initial = '{"type":"entity","name":"Original","entityType":"t","observations":[]}\n';
      fs.writeFileSync(f, initial, "utf8");

      // Spawn a live sleeper process that stays alive for 20s so the lock's PID is genuinely live.
      const holder = spawn(process.execPath, ["-e", "setTimeout(() => {}, 20000)"], {
        stdio: "ignore",
        windowsHide: true,
      });
      const lockPayload = JSON.stringify({
        pid: holder.pid,
        hostname: os.hostname(),
        token: "0123456789abcdef0123456789abcdef",
      });
      fs.writeFileSync(lockPath, lockPayload, "utf8");

      try {
        const p = spawn(binPath, ["--file", f], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
        let buf = "";
        const replies = [];
        p.stdout.setEncoding("utf8").on("data", (chunk) => {
          buf += chunk;
          let nl;
          while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            if (line.trim()) replies.push(JSON.parse(line));
          }
        });
        p.stderr.resume();
        p.stdin.on("error", () => {});

        await new Promise((resolve, reject) => {
          const t = setTimeout(() => reject(new Error("lock-wait init timeout")), 5_000);
          t.unref();
          const checkInit = () => {
            if (replies.some((m) => m.id === 1)) {
              clearTimeout(t);
              resolve();
            } else {
              setTimeout(checkInit, 2);
            }
          };
          p.stdin.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "initialize",
              params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "wait", version: "1" } },
            }) + "\n"
          );
          checkInit();
        });
        p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");

        const exited = new Promise((resolve) => {
          const t = setTimeout(() => {
            p.kill("SIGKILL");
            resolve({ timedOut: true, code: null, signal: "SIGKILL" });
          }, 5_000);
          t.unref();
          p.once("close", (code, signal) => {
            clearTimeout(t);
            resolve({ timedOut: false, code, signal });
          });
        });

        p.stdin.write(
          JSON.stringify({
            jsonrpc: "2.0",
            id: 2,
            method: "tools/call",
            params: { name: "create_entities", arguments: { entities: [{ name: "Blocked", entityType: "t", observations: [] }] } },
          }) + "\n"
        );

        await new Promise((res) => setTimeout(res, 200));
        const tSig = Date.now();
        p.kill("SIGTERM");
        const ex = await exited;
        const stopMs = Date.now() - tSig;

        assert.equal(ex.timedOut, false, "Server hung waiting for 20s lock instead of stopping on SIGTERM");
        assert(stopMs < 1000, `Server took ${stopMs} ms to exit on SIGTERM while waiting for lock (must be < 1000 ms)`);
        assert.equal(ex.code, 143, `Expected exit code 143 when interrupted waiting for lock, got code=${ex.code} signal=${ex.signal}`);

        const reply2 = replies.find((m) => m.id === 2);
        assert(reply2 && reply2.result?.isError === true, `Expected error reply that nothing was saved, got ${JSON.stringify(reply2)}`);
        const replyText = JSON.stringify(reply2);
        assert(replyText.includes("Nothing was saved"), `Expected 'Nothing was saved' in reply: ${replyText}`);

        assert.equal(fs.readFileSync(f, "utf8"), initial, "Memory file changed while lock was held by another process");
        assert.equal(fs.readFileSync(lockPath, "utf8"), lockPayload, "Other process's live lock was modified or removed");
        const extraFiles = fs.readdirSync(dir).filter((n) => n !== "locked.jsonl" && n !== "locked.jsonl.lock");
        assert.deepEqual(extraFiles, [], `Leftover files after SIGTERM during lock wait: ${extraFiles.join(", ")}`);
        console.log(`PASS POSIX SIGTERM DURING LOCK WAIT: exited 143 in ${stopMs} ms, replied error, other lock untouched, 0 leftovers`);
      } finally {
        holder.kill("SIGKILL");
        await new Promise((r) => (holder.exitCode !== null || holder.signalCode !== null ? r() : holder.once("close", r)));
      }
    }
  }

  console.log(
    `KILL TEST PASS: ${KILLS}/${KILLS} mid-save kills atomic (old=${keptOld}, new=${landedNew}, dead-locks-taken-over=${lockSeenLeftBehind}, max_recover_ms=${maxRecoverMs})`
  );
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
