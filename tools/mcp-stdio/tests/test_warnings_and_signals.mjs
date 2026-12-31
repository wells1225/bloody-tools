// Warning delivery (Item 3) and POSIX signal-while-stderr-stuck (Item 4) tests
// for Bloody Tools' shared MCP stdio loop (bloody-tools-memory, bloody-tools-thinking, bloody-tools-time).
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const isWin = process.platform === "win32";
const suffix = isWin ? ".exe" : "-linux-generic";
const memBin = path.resolve(argValue("--memory-bin") ?? process.env.BLOODY_TOOLS_MEMORY_BIN ?? `target/bloody-tools-memory${suffix}`);
const thinkBin = path.resolve(argValue("--thinking-bin") ?? process.env.BLOODY_TOOLS_THINKING_BIN ?? `target/bloody-tools-thinking${suffix}`);
const timeBin = path.resolve(argValue("--time-bin") ?? process.env.BLOODY_TOOLS_TIME_BIN ?? `target/bloody-tools-time${suffix}`);
const lockTestBin = path.resolve(
  argValue("--lock-test-bin") ?? process.env.BLOODY_TOOLS_MEMORY_LOCK_TEST_BIN ?? `target/bloody-tools-memory-lock-test${suffix}`
);

for (const [label, p] of [
  ["bloody-tools-memory", memBin],
  ["bloody-tools-thinking", thinkBin],
  ["bloody-tools-time", timeBin],
  ["bloody-tools-memory-lock-test", lockTestBin],
]) {
  assert(fs.existsSync(p), `Missing ${label} binary: ${p}`);
}

const INIT_LINE =
  JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "warn-test", version: "1" } },
  }) + "\n";
const INIT_NOTIF = JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n";

async function runNormalStderrSession(bin, args, envExtra, calls, timeoutMs = 5000) {
  const p = spawn(bin, args, {
    env: { ...process.env, ...envExtra },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
  let outBuf = "";
  let errBuf = "";
  const waiters = new Map();

  p.stdout.setEncoding("utf8").on("data", (d) => {
    outBuf += d;
    let nl;
    while ((nl = outBuf.indexOf("\n")) >= 0) {
      const line = outBuf.slice(0, nl);
      outBuf = outBuf.slice(nl + 1);
      if (!line.trim()) continue;
      const msg = JSON.parse(line);
      if (msg.id !== undefined && waiters.has(msg.id)) {
        const w = waiters.get(msg.id);
        waiters.delete(msg.id);
        w.resolve(msg);
      }
    }
  });
  p.stderr.setEncoding("utf8").on("data", (d) => {
    errBuf += d;
  });

  const exited = new Promise((resolve) => {
    p.once("close", (code, signal) => resolve({ code, signal }));
  });

  const ask = (id, lineStr) =>
    new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        p.kill("SIGKILL");
        reject(new Error(`Timeout waiting for reply id=${id}. stderr=${errBuf}`));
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
      p.stdin.write(lineStr + "\n");
    });

  const initResp = await ask(1, INIT_LINE.trimEnd());
  assert.equal(initResp.id, 1);

  if (calls.length > 0) {
    p.stdin.write(INIT_NOTIF);
    for (const [id, lineStr] of calls) {
      const r = await ask(id, lineStr);
      assert.equal(r.id, id);
      assert.equal(r.result?.isError ?? false, false, `Tool call id=${id} failed: ${JSON.stringify(r)}`);
    }
  }

  // End input immediately after the call and require clean exit 0 with all warnings drained.
  p.stdin.end();
  const res = await Promise.race([
    exited,
    new Promise((_, reject) => {
      const t = setTimeout(() => {
        p.kill("SIGKILL");
        reject(new Error(`Process hung after stdin EOF. stderr=${errBuf}`));
      }, timeoutMs);
      t.unref();
    }),
  ]);
  assert.equal(res.signal, null, `Unexpected signal: ${res.signal}`);
  assert.equal(res.code, 0, `Expected exit 0, got ${res.code}. stderr=${errBuf}`);
  return errBuf;
}

function createFullFifoPosix(dir, tag) {
  const fifoPath = path.join(dir, `sig-err-${tag}.fifo`);
  execFileSync("mkfifo", [fifoPath]);
  const readerFd = fs.openSync(fifoPath, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
  const nbWriterFd = fs.openSync(fifoPath, fs.constants.O_WRONLY | fs.constants.O_NONBLOCK);
  const big = Buffer.alloc(4096, 65);
  const one = Buffer.alloc(1, 65);
  for (;;) {
    try {
      fs.writeSync(nbWriterFd, big);
    } catch (err) {
      if (err.code === "EAGAIN" || err.code === "EWOULDBLOCK") break;
      throw err;
    }
  }
  for (;;) {
    try {
      fs.writeSync(nbWriterFd, one);
    } catch (err) {
      if (err.code === "EAGAIN" || err.code === "EWOULDBLOCK") break;
      throw err;
    }
  }
  fs.closeSync(nbWriterFd);
  const blockingWriteFd = fs.openSync(fifoPath, fs.constants.O_WRONLY);
  return {
    fd: blockingWriteFd,
    cleanup() {
      try { fs.closeSync(blockingWriteFd); } catch {}
      try { fs.closeSync(readerFd); } catch {}
      try { fs.unlinkSync(fifoPath); } catch {}
    },
  };
}

async function runPosixSignalRound(tmpDir, tag, kind, bin, args, envExtra, sigName, memDir) {
  const fifo = createFullFifoPosix(tmpDir, tag);
  try {
    const p = spawn(bin, args, {
      env: { ...process.env, ...envExtra },
      stdio: ["pipe", "pipe", fifo.fd],
    });
    p.stdin.on("error", () => {});

    let outBuf = "";
    const waiters = new Map();
    p.stdout.setEncoding("utf8").on("data", (d) => {
      outBuf += d;
      let nl;
      while ((nl = outBuf.indexOf("\n")) >= 0) {
        const line = outBuf.slice(0, nl);
        outBuf = outBuf.slice(nl + 1);
        if (!line.trim()) continue;
        const msg = JSON.parse(line);
        if (msg.id !== undefined && waiters.has(msg.id)) {
          const w = waiters.get(msg.id);
          waiters.delete(msg.id);
          w.resolve(msg);
        }
      }
    });

    const exited = new Promise((resolve) => {
      p.once("close", (code, signal) => resolve({ code, signal }));
    });

    const ask = (id, lineStr) =>
      new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`${tag}: timeout waiting for id=${id}`));
        }, 5000);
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
        p.stdin.write(lineStr + "\n");
      });

    await ask(1, INIT_LINE.trimEnd());
    if (kind === "memory") {
      p.stdin.write(INIT_NOTIF);
      // Call 1 triggers the unreadable-line warnings onto the full stderr FIFO.
      const r1 = await ask(
        2,
        JSON.stringify({
          jsonrpc: "2.0",
          id: 2,
          method: "tools/call",
          params: {
            name: "create_entities",
            arguments: { entities: [{ name: `N_${tag}`, entityType: "T", observations: ["ok"] }] },
          },
        })
      );
      assert.equal(r1.result?.isError ?? false, false, `${tag}: save failed`);
      // Call 2 MUST still be answered while the warning writer is stuck on the full FIFO
      // (old 3c8cc3c freezes after call 1 and times out here).
      const r2 = await ask(
        3,
        JSON.stringify({
          jsonrpc: "2.0",
          id: 3,
          method: "tools/call",
          params: { name: "read_graph", arguments: {} },
        })
      );
      assert.equal(r2.result?.isError ?? false, false, `${tag}: post-warning read_graph failed`);
    } else if (kind === "thinking") {
      p.stdin.write(INIT_NOTIF);
      // Startup warning for MAX_THOUGHT_HISTORY=bad is queued after initialize; this call
      // MUST still be answered while the warning writer is stuck (old 3c8cc3c freezes here).
      const r1 = await ask(
        2,
        JSON.stringify({
          jsonrpc: "2.0",
          id: 2,
          method: "tools/call",
          params: {
            name: "sequentialthinking",
            arguments: { thought: "after-warn", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 },
          },
        })
      );
      assert.equal(r1.result?.isError ?? false, false, `${tag}: post-warning sequentialthinking failed`);
    } else if (kind === "time") {
      p.stdin.write(INIT_NOTIF);
      const r = await ask(
        2,
        JSON.stringify({
          jsonrpc: "2.0",
          id: 2,
          method: "tools/call",
          params: { name: "get_current_time", arguments: { timezone: "UTC" } },
        })
      );
      assert.equal(r.result?.isError ?? false, false, `${tag}: get_current_time failed`);
    }
    await new Promise((r) => setTimeout(r, 5));

    const tSig = Date.now();
    p.kill(sigName);
    const res = await Promise.race([
      exited,
      new Promise((resolve) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          resolve({ timedOut: true, code: null, signal: "SIGKILL" });
        }, 1000);
        t.unref();
      }),
    ]);
    const elapsedMs = Date.now() - tSig;
    if (res.timedOut) {
      return { ok: false, reason: `hung > 1000ms after ${sigName}` };
    }
    const expectedCode = sigName === "SIGTERM" ? 143 : 130;
    if (kind === "memory") {
      if (res.code !== expectedCode && res.signal !== sigName) {
        return { ok: false, reason: `memory expected ${expectedCode}/${sigName}, got ${JSON.stringify(res)}` };
      }
      const leftovers = fs.readdirSync(memDir).filter((n) => n !== "mem.jsonl");
      if (leftovers.length > 0) {
        return { ok: false, reason: `memory left lock/tmp files: ${leftovers.join(", ")}` };
      }
    } else {
      if (res.signal !== sigName && res.code !== expectedCode) {
        return { ok: false, reason: `${kind} expected ${sigName}/${expectedCode}, got ${JSON.stringify(res)}` };
      }
    }
    return { ok: true, elapsedMs };
  } finally {
    fifo.cleanup();
  }
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bloody-tools-warn-sig-"));
const t0 = performance.now();

try {
  // === Item 3: Warnings arrive once, in order, complete when stderr is read normally ===

  // 3a. bloody-tools-thinking with bad MAX_THOUGHT_HISTORY: stdin ends right after initialize
  {
    const err = await runNormalStderrSession(thinkBin, [], { MAX_THOUGHT_HISTORY: "bad" }, []);
    const lines = err.split(/\r?\n/).filter((l) => l.length > 0);
    assert.equal(lines.length, 1, `thinking(init+EOF): expected 1 warning line, got ${JSON.stringify(lines)}`);
    assert.equal(
      lines[0],
      'MAX_THOUGHT_HISTORY must be a positive integer, got "bad"; using 1000',
      `thinking(init+EOF): unexpected warning: ${lines[0]}`
    );
  }

  // 3b. bloody-tools-thinking with bad MAX_THOUGHT_HISTORY: stdin ends right after first tool call
  {
    const err = await runNormalStderrSession(thinkBin, [], { MAX_THOUGHT_HISTORY: "bad" }, [
      [
        2,
        JSON.stringify({
          jsonrpc: "2.0",
          id: 2,
          method: "tools/call",
          params: {
            name: "sequentialthinking",
            arguments: { thought: "one", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 },
          },
        }),
      ],
    ]);
    const lines = err.split(/\r?\n/).filter((l) => l.length > 0);
    assert.equal(lines.length, 1, `thinking(1call+EOF): expected 1 warning line, got ${JSON.stringify(lines)}`);
    assert.equal(
      lines[0],
      'MAX_THOUGHT_HISTORY must be a positive integer, got "bad"; using 1000',
      `thinking(1call+EOF): unexpected warning: ${lines[0]}`
    );
  }

  // 3c. bloody-tools-memory with dead-PID stale lock + 8 unreadable lines: stdin ends right after 1st save
  {
    const dir = fs.mkdtempSync(path.join(tmpDir, "mem-warn-save-"));
    const f = path.join(dir, "mem.jsonl");
    fs.writeFileSync(
      f,
      "broken line\n".repeat(8) + '{"type":"entity","name":"Base","entityType":"T","observations":[]}\n',
      "utf8"
    );
    fs.writeFileSync(
      `${f}.lock`,
      JSON.stringify({ pid: 99999999, hostname: os.hostname(), token: "deadbeef0123456789abcdef01234567" }),
      "utf8"
    );
    const err = await runNormalStderrSession(memBin, ["--file", f], {}, [
      [
        2,
        JSON.stringify({
          jsonrpc: "2.0",
          id: 2,
          method: "tools/call",
          params: {
            name: "create_entities",
            arguments: { entities: [{ name: "AfterWarn", entityType: "T", observations: ["ok"] }] },
          },
        }),
      ],
    ]);
    const lines = err.split(/\r?\n/).filter((l) => l.length > 0);
    assert.equal(lines.length, 7, `memory(save+EOF): expected 7 warning lines, got ${lines.length}: ${JSON.stringify(lines)}`);
    assert(lines[0].startsWith("Breaking stale memory file lock "), `Expected stale lock warning first, got: ${lines[0]}`);
    for (let i = 1; i <= 5; i++) {
      assert.equal(lines[i], "Skipping malformed line in memory file", `Line ${i} mismatch: ${lines[i]}`);
    }
    assert.equal(
      lines[6],
      "Further unreadable-line warnings will not be shown for the rest of this session.",
      `Line 6 mismatch: ${lines[6]}`
    );
    const leftovers = fs.readdirSync(dir).filter((n) => n !== "mem.jsonl");
    assert.deepEqual(leftovers, [], `memory(save+EOF) leftovers: ${leftovers.join(", ")}`);
  }

  // 3d. bloody-tools-memory with 8 unreadable lines: stdin ends right after 1st read_graph
  {
    const dir = fs.mkdtempSync(path.join(tmpDir, "mem-warn-read-"));
    const f = path.join(dir, "mem.jsonl");
    fs.writeFileSync(
      f,
      "broken line\n".repeat(8) + '{"type":"entity","name":"Base","entityType":"T","observations":[]}\n',
      "utf8"
    );
    const err = await runNormalStderrSession(memBin, ["--file", f], {}, [
      [2, JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/call", params: { name: "read_graph", arguments: {} } })],
    ]);
    const lines = err.split(/\r?\n/).filter((l) => l.length > 0);
    assert.equal(lines.length, 6, `memory(read+EOF): expected 6 warning lines, got ${lines.length}: ${JSON.stringify(lines)}`);
    for (let i = 0; i < 5; i++) {
      assert.equal(lines[i], "Skipping malformed line in memory file");
    }
    assert.equal(lines[5], "Further unreadable-line warnings will not be shown for the rest of this session.");
  }

  // 3e. 200 warnings in one run via bloody_tools_mcp_stdio.WarnWriter over a real OS stderr pipe
  {
    const p = spawn(lockTestBin, ["warn-burst", "200"], {
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    let errBuf = "";
    p.stderr.setEncoding("utf8").on("data", (d) => {
      errBuf += d;
    });
    const res = await new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        p.kill("SIGKILL");
        reject(new Error("warn-burst 200 timed out"));
      }, 5000);
      t.unref();
      p.once("close", (code, signal) => {
        clearTimeout(t);
        resolve({ code, signal });
      });
    });
    assert.equal(res.signal, null);
    assert.equal(res.code, 0, `warn-burst 200 exit=${res.code}`);
    assert(errBuf.endsWith("\n"), "warn-burst 200 stderr did not end with newline");
    const lines = errBuf.slice(0, -1).split(/\r?\n/);
    assert.equal(lines.length, 200, `warn-burst 200: expected 200 lines, got ${lines.length}`);
    for (let i = 0; i < 200; i++) {
      const expected = `warn-${String(i).padStart(3, "0")}`;
      assert.equal(lines[i], expected, `warn-burst 200 mismatch at ${i}: got ${JSON.stringify(lines[i])}`);
    }
  }

  // 3f. 200 warnings with a 100%-full unread stderr pipe must end cleanly within 1s (exit 0, no hang)
  {
    if (!isWin) {
      const fifo = createFullFifoPosix(tmpDir, "burst-200");
      try {
        const tB = Date.now();
        const p = spawn(lockTestBin, ["warn-burst", "200"], { stdio: ["ignore", "ignore", fifo.fd] });
        const res = await new Promise((resolve, reject) => {
          const t = setTimeout(() => {
            p.kill("SIGKILL");
            reject(new Error("warn-burst 200 hung on full stderr FIFO"));
          }, 1500);
          t.unref();
          p.once("close", (code, signal) => {
            clearTimeout(t);
            resolve({ code, signal });
          });
        });
        assert.equal(res.signal, null);
        assert.equal(res.code, 0);
        assert(Date.now() - tB < 1000, `warn-burst 200 on full FIFO took ${Date.now() - tB}ms (>1s)`);
      } finally {
        fifo.cleanup();
      }
    } else {
      const wrapper = `
        const { spawn } = require("node:child_process");
        const [bin] = process.argv.slice(1);
        const filler = spawn(process.execPath, ["-e", "process.stderr.write(Buffer.alloc(512 * 1024, 65))"], {
          stdio: ["ignore", "ignore", "inherit"],
          windowsHide: true,
        });
        setTimeout(() => {
          const t0 = Date.now();
          const child = spawn(bin, ["warn-burst", "200"], {
            stdio: ["ignore", "ignore", "inherit"],
            windowsHide: true,
          });
          child.on("close", (code, signal) => {
            const ms = Date.now() - t0;
            try { filler.kill("SIGKILL"); } catch {}
            if (signal || code !== 0 || ms >= 1000) process.exit(code || 1);
            process.exit(0);
          });
        }, 120);
      `;
      const p = spawn(process.execPath, ["-e", wrapper, lockTestBin], {
        stdio: ["ignore", "ignore", "pipe"],
        windowsHide: true,
      });
      p.stderr.pause();
      const res = await new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error("warn-burst 200 hung on full stderr pipe"));
        }, 2000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(res.signal, null);
      assert.equal(res.code, 0, `warn-burst 200 full-pipe wrapper failed: code=${res.code}`);
    }
  }

  // 3g. Failed-start error messages arrive complete on normal stderr with exit 1 (Point 11)
  {
    const runStartFail = (bin, args, envExtra) =>
      new Promise((resolve, reject) => {
        const p = spawn(bin, args, {
          env: { ...process.env, ...envExtra },
          stdio: ["ignore", "pipe", "pipe"],
          windowsHide: true,
        });
        let errBuf = "";
        p.stderr.setEncoding("utf8").on("data", (d) => {
          errBuf += d;
        });
        const t = setTimeout(() => {
          p.kill("SIGKILL");
          reject(new Error(`start-fail timed out for ${bin}`));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal, stderr: errBuf });
        });
      });

    const memRes = await runStartFail(memBin, ["--file", path.join(tmpDir, "unused.jsonl")], {
      MEMORY_MAX_ENTITIES: "bad",
    });
    assert.equal(memRes.signal, null);
    assert.equal(memRes.code, 1, `memory bad limit expected exit 1, got ${memRes.code}`);
    assert(
      memRes.stderr.includes("MEMORY_MAX_ENTITIES") && memRes.stderr.endsWith("\n"),
      `memory bad limit missing full stderr message: ${JSON.stringify(memRes.stderr)}`
    );

    const timeRes = await runStartFail(timeBin, ["--local-timezone", "Bad/Zone"], {});
    assert.equal(timeRes.signal, null);
    assert.equal(timeRes.code, 1, `time bad tz expected exit 1, got ${timeRes.code}`);
    assert(
      timeRes.stderr.includes("Bad/Zone") && timeRes.stderr.includes("IANA") && timeRes.stderr.endsWith("\n"),
      `time bad tz missing full stderr message: ${JSON.stringify(timeRes.stderr)}`
    );
  }

  console.log(
    "PASS WARNINGS ARRIVE: thinking(init+EOF, 1call+EOF), memory(save+EOF 7/7 in order, read+EOF 6/6 in order), warn-burst 200/200 in order + full-stderr bounded exit, failed-start full messages (memory bad limit, time bad tz)"
  );

  // === Item 4: POSIX SIGTERM + SIGINT while writer is stuck on full unread stderr ===
  if (isWin) {
    console.log(
      "SKIP SIGNAL WITH FULL STDERR: POSIX SIGTERM/SIGINT and mkfifo not checked on this system (run on Linux/macOS)"
    );
  } else {
    const tSigStart = performance.now();
    const targets = [
      { label: "bloody-tools-memory", kind: "memory", bin: memBin },
      { label: "bloody-tools-thinking", kind: "thinking", bin: thinkBin },
      { label: "bloody-tools-time", kind: "time", bin: timeBin },
    ];
    let maxMs = 0;
    for (const target of targets) {
      for (const sigName of ["SIGTERM", "SIGINT"]) {
        let next = 0;
        let failed = 0;
        let firstErr = "";
        const worker = async () => {
          while (next < 50) {
            const idx = next++;
            const tag = `${target.kind}-${sigName}-${idx}`;
            let args = [];
            let envExtra = {};
            let memDir = null;
            if (target.kind === "memory") {
              memDir = fs.mkdtempSync(path.join(tmpDir, `m-${tag}-`));
              const mf = path.join(memDir, "mem.jsonl");
              fs.writeFileSync(
                mf,
                "broken line\n".repeat(8) + '{"type":"entity","name":"Base","entityType":"T","observations":[]}\n',
                "utf8"
              );
              args = ["--file", mf];
            } else if (target.kind === "thinking") {
              envExtra = { MAX_THOUGHT_HISTORY: "bad" };
            } else {
              args = ["--local-timezone", "UTC"];
            }
            const r = await runPosixSignalRound(tmpDir, tag, target.kind, target.bin, args, envExtra, sigName, memDir);
            if (!r.ok) {
              failed++;
              if (!firstErr) firstErr = `round ${idx}: ${r.reason}`;
            } else if (r.elapsedMs > maxMs) {
              maxMs = r.elapsedMs;
            }
          }
        };
        await Promise.all([worker(), worker()]);
        assert.equal(failed, 0, `${target.label} ${sigName} with full stderr: ${failed}/50 failed (${firstErr})`);
      }
    }
    const sigSec = ((performance.now() - tSigStart) / 1000).toFixed(2);
    console.log(
      `PASS SIGNAL WITH FULL STDERR: 300/300 rounds ended <1s (50 SIGTERM + 50 SIGINT each for memory, thinking, time; max=${maxMs}ms, 0 memory leftovers) in ${sigSec}s`
    );
  }

  console.log(`ALL WARNING & SIGNAL TESTS PASSED in ${((performance.now() - t0) / 1000).toFixed(2)}s`);
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
