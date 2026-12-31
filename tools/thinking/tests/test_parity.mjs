// Differential parity test: @modelcontextprotocol/server-sequential-thinking 2.2.2 vs bloody-tools-thinking.
// Covers CLI flags, tools/list exact schema, MAX_THOUGHT_HISTORY (1, 3, unset, bad values),
// JS Object.keys branch ordering, __proto__/constructor, emoji & lone surrogates, lenient inputs,
// invalid calls leaving state unchanged, and 350 seeded randomized sequences.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { ensureOfficialThinking222 } from "./official_helper.mjs";

function argValue(flag) {
  const idx = process.argv.indexOf(flag);
  return idx >= 0 && idx + 1 < process.argv.length ? process.argv[idx + 1] : undefined;
}

const defaultBin = process.platform === "win32" ? "target/bloody-tools-thinking.exe" : "target/bloody-tools-thinking-linux-generic";
const binPath = path.resolve(argValue("--bin") ?? process.env.BLOODY_TOOLS_THINKING_BIN ?? defaultBin);
const officialPath = ensureOfficialThinking222(argValue("--official") ?? process.env.OFFICIAL_THINKING_JS);
assert(fs.existsSync(binPath), `Missing bloody-tools-thinking binary: ${binPath}`);

function startServer(kind, cmd, args, env = {}) {
  const fullEnv = { ...process.env, DISABLE_THOUGHT_LOGGING: "true", ...env };
  for (const [k, v] of Object.entries(env)) {
    if (v === undefined) delete fullEnv[k];
  }
  const p = spawn(cmd, args, { env: fullEnv, stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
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
    for (const [, w] of waiters) w.reject(new Error(`${kind} exited early (${code}). stderr=${stderr}`));
    waiters.clear();
  });
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => {
        waiters.delete(id);
        reject(new Error(`${kind} timeout on ${method}. stderr=${stderr}`));
      }, 15_000);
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
  const sendRaw = (rawJsonLine, id) =>
    new Promise((resolve, reject) => {
      const t = setTimeout(() => {
        waiters.delete(id);
        reject(new Error(`${kind} timeout on raw id=${id}. stderr=${stderr}`));
      }, 15_000);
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
      p.stdin.write(rawJsonLine + "\n");
    });
  return {
    proc: p,
    ask,
    sendRaw,
    call: (argsObj) => ask("tools/call", { name: "sequentialthinking", arguments: argsObj }),
    async init() {
      const r = await ask("initialize", {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: { name: "thinking-parity", version: "1.0.0" },
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
      return r;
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
          reject(new Error(`${kind} hung on close() after stdin EOF. stderr=${stderr}`));
        }, 5000);
        t.unref();
        p.once("close", (code, signal) => {
          clearTimeout(t);
          resolve({ code, signal });
        });
      });
      assert.equal(res.signal, null, `${kind} exited with signal ${res.signal} on close(). stderr=${stderr}`);
      assert.equal(res.code, 0, `${kind} exited with code ${res.code} on close(). stderr=${stderr}`);
    },
    getStderr: () => stderr,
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

let matches = 0;
let differences = 0;
const diffLog = [];

function record(label, ok, detail = "") {
  if (ok) {
    matches++;
  } else {
    differences++;
    diffLog.push(`DIFF [${label}]: ${detail}`);
  }
}

function compareCall(label, rOff, rBld) {
  const errOff = Boolean(rOff.error || rOff.result?.isError);
  const errBld = Boolean(rBld.error || rBld.result?.isError);
  if (errOff !== errBld) {
    record(label, false, `isError mismatch: official=${errOff} (${JSON.stringify(rOff).slice(0, 200)}) vs blood=${errBld} (${JSON.stringify(rBld).slice(0, 200)})`);
    return;
  }
  if (errOff) {
    record(label, true);
    return;
  }
  const sameContent = JSON.stringify(rOff.result?.content) === JSON.stringify(rBld.result?.content);
  const sameStruct = JSON.stringify(rOff.result?.structuredContent) === JSON.stringify(rBld.result?.structuredContent);
  record(
    label,
    sameContent && sameStruct,
    `off=${JSON.stringify(rOff.result)} vs bld=${JSON.stringify(rBld.result)}`
  );
}

// --- Part A: CLI options & version ---
{
  const runCli = (args, env = {}) =>
    new Promise((resolve) => {
      const p = spawn(binPath, args, { env: { ...process.env, ...env }, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
      let stdout = "";
      let stderr = "";
      p.stdout.setEncoding("utf8").on("data", (d) => (stdout += d));
      p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
      p.on("close", (code) => resolve({ code, stdout: stdout.trim(), stderr: stderr.trim() }));
    });

  const ver = await runCli(["--version"]);
  record("cli: --version", ver.code === 0 && ver.stdout.startsWith("bloody-tools-thinking 0.1.0") && ver.stdout.includes("2.2.2"), JSON.stringify(ver));

  const http1 = await runCli(["--transport", "streamable-http"]);
  record("cli: --transport streamable-http refused", http1.code !== 0 && http1.stderr.toLowerCase().includes("streamable-http"), JSON.stringify(http1));

  const http2 = await runCli(["--transport=streamable-http"]);
  record("cli: --transport=streamable-http refused", http2.code !== 0 && http2.stderr.toLowerCase().includes("streamable-http"), JSON.stringify(http2));

  for (const [label, args] of [
    ["unknown flag", ["--bogus"]],
    ["missing transport value", ["--transport"]],
    ["empty transport value", ["--transport="]],
    ["unknown transport", ["--transport", "ws"]],
    ["repeated --version", ["--version", "--version"]],
    ["--version with --transport", ["--version", "--transport", "stdio"]],
  ]) {
    const r = await runCli(args);
    record(`cli rejected: ${label}`, r.code !== 0 && r.stderr.length > 0, JSON.stringify(r));
  }

  // --transport stdio and --transport=stdio work
  for (const args of [["--transport", "stdio"], ["--transport=stdio"]]) {
    const s = startServer("blood-cli", binPath, args);
    const init = await s.init();
    const res = await s.call({ thought: "ok", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 });
    await s.close();
    record(
      `cli accepted: ${args.join(" ")}`,
      init.result?.serverInfo?.name === "bloody-tools-thinking" && res.result?.structuredContent?.thoughtHistoryLength === 1,
      JSON.stringify(res)
    );
  }
}

// --- Part B: Schema, serverInfo, lenient inputs, branch ordering, lone surrogates ---
{
  const off = startServer("official", process.execPath, [officialPath]);
  const bld = startServer("blood", binPath, []);
  const iOff = await off.init();
  const iBld = await bld.init();
  record(
    "serverInfo identity",
    iBld.result?.serverInfo?.name === "bloody-tools-thinking" &&
      iBld.result?.serverInfo?.version === "0.1.0" &&
      iOff.result?.serverInfo?.name === "sequential-thinking-server",
    JSON.stringify(iBld.result?.serverInfo)
  );

  const lOff = await off.ask("tools/list", {});
  const lBld = await bld.ask("tools/list", {});
  let toolsEqual = true;
  let toolsDiff = "";
  try {
    assert.deepStrictEqual(lBld.result, lOff.result);
  } catch (e) {
    toolsEqual = false;
    toolsDiff = e.message;
  }
  record("tools/list exact parity", toolsEqual, toolsDiff);

  // Lenient inputs + bad inputs (bad inputs must leave state unchanged!)
  const inputCases = [
    ["basic", { thought: "step 1", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 3 }],
    ["raise totalThoughts", { thought: "step 5", nextThoughtNeeded: true, thoughtNumber: 5, totalThoughts: 2 }],
    ["empty thought string", { thought: "", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 }],
    ["bool string true", { thought: "b1", nextThoughtNeeded: "true", thoughtNumber: 1, totalThoughts: 2 }],
    ["bool string FALSE", { thought: "b2", nextThoughtNeeded: "FALSE", thoughtNumber: 1, totalThoughts: 2 }],
    ["bool string tRuE", { thought: "b3", nextThoughtNeeded: "tRuE", thoughtNumber: 1, totalThoughts: 2, isRevision: "True", needsMoreThoughts: "fAlSe" }],
    ["bool string bad spaces", { thought: "b4", nextThoughtNeeded: " true ", thoughtNumber: 1, totalThoughts: 2 }],
    ["bool number 1 rejected", { thought: "b5", nextThoughtNeeded: 1, thoughtNumber: 1, totalThoughts: 2 }],
    ["bool null rejected", { thought: "b6", nextThoughtNeeded: null, thoughtNumber: 1, totalThoughts: 2 }],
    ["num string plain", { thought: "n1", nextThoughtNeeded: true, thoughtNumber: "3", totalThoughts: "7" }],
    ["num string spaces", { thought: "n2", nextThoughtNeeded: true, thoughtNumber: " 42 ", totalThoughts: "\t\n50\r" }],
    ["num string unicode ws", { thought: "n2u", nextThoughtNeeded: true, thoughtNumber: "\u00A09\uFEFF", totalThoughts: "10" }],
    ["num string plus", { thought: "n3", nextThoughtNeeded: true, thoughtNumber: "+3", totalThoughts: "+4" }],
    ["num string trailing dot", { thought: "n4", nextThoughtNeeded: true, thoughtNumber: "3.", totalThoughts: "4." }],
    ["num string leading dot exp", { thought: "n5", nextThoughtNeeded: true, thoughtNumber: ".5e1", totalThoughts: "1e2" }],
    ["num string float whole", { thought: "n6", nextThoughtNeeded: true, thoughtNumber: "3.0", totalThoughts: "100e-1" }],
    ["num string hex", { thought: "n7", nextThoughtNeeded: true, thoughtNumber: "0x10", totalThoughts: "0X1a" }],
    ["num string bin/oct", { thought: "n8", nextThoughtNeeded: true, thoughtNumber: "0b101", totalThoughts: "0o10" }],
    ["num string leading zeros", { thought: "n9", nextThoughtNeeded: true, thoughtNumber: "007", totalThoughts: "0010" }],
    ["num bool true -> 1", { thought: "n10", nextThoughtNeeded: true, thoughtNumber: true, totalThoughts: true }],
    ["num bool false -> err", { thought: "n11", nextThoughtNeeded: true, thoughtNumber: false, totalThoughts: 2 }],
    ["num null -> err", { thought: "n12", nextThoughtNeeded: true, thoughtNumber: null, totalThoughts: 2 }],
    ["num empty str -> err", { thought: "n13", nextThoughtNeeded: true, thoughtNumber: "", totalThoughts: 2 }],
    ["num spaces str -> err", { thought: "n14", nextThoughtNeeded: true, thoughtNumber: "   ", totalThoughts: 2 }],
    ["num signed hex -> err", { thought: "n15", nextThoughtNeeded: true, thoughtNumber: "+0x10", totalThoughts: 2 }],
    ["num float fraction -> err", { thought: "n16", nextThoughtNeeded: true, thoughtNumber: 1.5, totalThoughts: 2 }],
    ["num string fraction -> err", { thought: "n17", nextThoughtNeeded: true, thoughtNumber: "1.5", totalThoughts: 2 }],
    ["num zero -> err", { thought: "n18", nextThoughtNeeded: true, thoughtNumber: 0, totalThoughts: 2 }],
    ["num negative -> err", { thought: "n19", nextThoughtNeeded: true, thoughtNumber: -1, totalThoughts: 2 }],
    ["num max safe int", { thought: "n20", nextThoughtNeeded: true, thoughtNumber: 9007199254740991, totalThoughts: 9007199254740991 }],
    ["num over max safe int -> err", { thought: "n21", nextThoughtNeeded: true, thoughtNumber: 9007199254740992, totalThoughts: 9007199254740992 }],
    ["num JSON 3.0 & 1e2", { thought: "n22", nextThoughtNeeded: true, thoughtNumber: 3.0, totalThoughts: 1e2 }],
    ["opt revisesThought null -> err", { thought: "o1", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, revisesThought: null }],
    ["opt branchFromThought null -> err", { thought: "o2", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchFromThought: null }],
    ["opt isRevision null -> err", { thought: "o3", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, isRevision: null }],
    ["opt needsMoreThoughts null -> err", { thought: "o4", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, needsMoreThoughts: null }],
    ["opt branchId null -> err", { thought: "o5", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchId: null }],
    ["opt branchId number -> err", { thought: "o6", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchId: 123 }],
    ["missing thought -> err", { nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2 }],
    ["non-string thought -> err", { thought: 123, nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2 }],
    ["missing nextThoughtNeeded -> err", { thought: "x", thoughtNumber: 1, totalThoughts: 2 }],
    ["missing thoughtNumber -> err", { thought: "x", nextThoughtNeeded: true, totalThoughts: 2 }],
    ["missing totalThoughts -> err", { thought: "x", nextThoughtNeeded: true, thoughtNumber: 1 }],
    ["unknown extra fields ignored", { thought: "x", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, extraA: 123, extraB: { k: "v" } }],
    ["branchId without branchFromThought ignored", { thought: "x", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchId: "orphan" }],
    ["branchFromThought without branchId ignored", { thought: "x", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchFromThought: 1 }],
    ["empty branchId ignored", { thought: "x", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchFromThought: 1, branchId: "" }],
  ];
  for (const [label, args] of inputCases) {
    const [rOff, rBld] = await Promise.all([off.call(args), bld.call(args)]);
    compareCall(`input: ${label}`, rOff, rBld);
  }

  // JS Object.keys branch ordering: array indices ascending first, then insertion order
  const branchIds = ["z", "10", "2", "0", "01", "-1", "4294967294", "4294967295", "__proto__", "constructor", "toString", "🚀", "a", "2", "z"];
  for (let i = 0; i < branchIds.length; i++) {
    const args = { thought: `b-${i}`, nextThoughtNeeded: true, thoughtNumber: i + 1, totalThoughts: 20, branchFromThought: 1, branchId: branchIds[i] };
    const [rOff, rBld] = await Promise.all([off.call(args), bld.call(args)]);
    compareCall(`branch-order[${i}]=${branchIds[i]}`, rOff, rBld);
  }

  // Lone surrogate escape in inbound arguments (must return id-matched reply with \ufffd instead of timing out)
  const rawSur = '{"jsonrpc":"2.0","id":9999,"method":"tools/call","params":{"name":"sequentialthinking","arguments":{"thought":"x\\ud83dy","nextThoughtNeeded":true,"thoughtNumber":1,"totalThoughts":2,"branchFromThought":1,"branchId":"b\\udc00z"}}}';
  const surRes = await bld.sendRaw(rawSur, 9999);
  record(
    "inbound lone surrogate repaired with id-matched reply",
    !surRes.result?.isError && surRes.result?.structuredContent?.branches?.includes("b\ufffdz"),
    JSON.stringify(surRes)
  );

  await off.close();
  await bld.close();
}

// --- Part C: MAX_THOUGHT_HISTORY (1, 3, bad values -> warn & fallback 1000) ---
{
  for (const cap of ["1", "3"]) {
    const off = startServer("off-cap", process.execPath, [officialPath], { MAX_THOUGHT_HISTORY: cap });
    const bld = startServer("bld-cap", binPath, [], { MAX_THOUGHT_HISTORY: cap });
    await off.init();
    await bld.init();
    const seq = ["a", "10", "b", "2", "a", "c", null, "b", "0", "a"];
    for (let i = 0; i < seq.length; i++) {
      const args = {
        thought: `evict-${i}`,
        nextThoughtNeeded: true,
        thoughtNumber: i + 1,
        totalThoughts: seq.length,
        ...(seq[i] !== null ? { branchFromThought: 1, branchId: seq[i] } : {}),
      };
      const [rOff, rBld] = await Promise.all([off.call(args), bld.call(args)]);
      compareCall(`cap=${cap} step=${i}`, rOff, rBld);
    }
    await off.close();
    await bld.close();
  }

  for (const bad of ["0", "-5", "abc", "1.5", "1e2", "9007199254740992"]) {
    const bld = startServer("bld-bad-cap", binPath, [], { MAX_THOUGHT_HISTORY: bad });
    await bld.init();
    const r = await bld.call({ thought: "ok", nextThoughtNeeded: false, thoughtNumber: 1, totalThoughts: 1 });
    await bld.close();
    const errOut = bld.getStderr();
    record(
      `bad MAX_THOUGHT_HISTORY=${bad} warns and falls back to 1000`,
      !r.result?.isError &&
        r.result?.structuredContent?.thoughtHistoryLength === 1 &&
        errOut.includes(`MAX_THOUGHT_HISTORY must be a positive integer, got "${bad}"; using 1000`),
      `stderr=${JSON.stringify(errOut)} res=${JSON.stringify(r)}`
    );
  }
}

// --- Part D: 350 seeded randomized sequences (with MAX_THOUGHT_HISTORY=7 to hammer evictions & branch return order) ---
{
  const rng = makeRng(20261229);
  const off = startServer("off-rand", process.execPath, [officialPath], { MAX_THOUGHT_HISTORY: "7" });
  const bld = startServer("bld-rand", binPath, [], { MAX_THOUGHT_HISTORY: "7" });
  await off.init();
  await bld.init();
  const pool = ["alpha", "beta", "0", "1", "2", "10", "01", "4294967294", "4294967295", "__proto__", "constructor", "🌿", ""];
  const pick = (arr) => arr[Math.floor(rng() * arr.length)];

  for (let i = 0; i < 350; i++) {
    const r = rng();
    let args;
    if (r < 0.12) {
      // Invalid call: must fail identically and NOT mutate history/branches
      args = pick([
        { thought: "bad", nextThoughtNeeded: "maybe", thoughtNumber: 1, totalThoughts: 2 },
        { thought: "bad", nextThoughtNeeded: true, thoughtNumber: 0, totalThoughts: 2 },
        { thought: "bad", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: "1.5" },
        { thought: "bad", nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2, branchFromThought: null },
        { thought: 99, nextThoughtNeeded: true, thoughtNumber: 1, totalThoughts: 2 },
      ]);
    } else {
      const tn = 1 + Math.floor(rng() * 12);
      const tt = 1 + Math.floor(rng() * 10);
      const ntn = rng() < 0.5 ? (rng() < 0.5 ? true : "TRUE") : (rng() < 0.5 ? false : "false");
      args = {
        thought: `rand-${i}`,
        nextThoughtNeeded: ntn,
        thoughtNumber: rng() < 0.25 ? String(tn) : tn,
        totalThoughts: rng() < 0.25 ? ` ${tt} ` : tt,
      };
      if (rng() < 0.25) {
        args.isRevision = rng() < 0.5 ? true : "true";
        args.revisesThought = 1 + Math.floor(rng() * 5);
      }
      if (rng() < 0.55) {
        args.branchFromThought = rng() < 0.3 ? "0x1" : 1 + Math.floor(rng() * 5);
      }
      if (rng() < 0.65) {
        args.branchId = pick(pool);
      }
      if (rng() < 0.15) {
        args.needsMoreThoughts = "False";
      }
    }
    const [rOff, rBld] = await Promise.all([off.call(args), bld.call(args)]);
    compareCall(`rand[${i}]`, rOff, rBld);
  }

  await off.close();
  await bld.close();
}

console.log(`PARITY SUMMARY: matches=${matches} differences=${differences}`);
if (diffLog.length > 0) {
  for (const d of diffLog.slice(0, 20)) console.error(d);
}
assert.equal(differences, 0, `Parity test had ${differences} differences`);
