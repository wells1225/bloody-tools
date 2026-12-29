// Edge-case file preservation tests:
// broken lines, unknown types, extra fields, CRLF, UTF-8 BOM, no final newline, duplicate names,
// invalid UTF-8 refusal, read-only file refusal, and symlink behavior.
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

function startServer(kind, cmd, args, filePath) {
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
        w(msg);
      }
    }
  });
  p.stderr.setEncoding("utf8").on("data", (d) => (stderr += d));
  const ask = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++nextId;
      const t = setTimeout(() => reject(new Error(`${kind} timeout on ${method}. stderr=${stderr}`)), 10_000);
      t.unref();
      waiters.set(id, (m) => {
        clearTimeout(t);
        resolve(m);
      });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  return {
    async init() {
      await ask("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "edge", version: "1" } });
      p.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    },
    call: (name, argumentsObj) => ask("tools/call", { name, arguments: argumentsObj }),
    async close() {
      p.stdin.end();
      await new Promise((r) => {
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

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "brisk-edge-"));
let passed = 0;

try {
  // 1. Kitchen-sink valid UTF-8 file: BOM, CRLF, broken JSON, non-object JSON, unknown type,
  //    invalid entity, invalid relation, extra fields on entity & relation, duplicate entity names, no final newline.
  {
    const lines = [
      '\uFEFF{"type":"entity","name":"BomFirst","entityType":"T","observations":["bom"]}',
      '{"type":"entity","name":"Dup","entityType":"Person","observations":["first"],"createdAt":"2026-01-01","meta":{"k":1},"tags":[1,2]}',
      '{"type":"entity","name":"Dup","entityType":"Bot","observations":["second"],"extra2":true}',
      '{"type":"entity","name":"Target","entityType":"Place","observations":["ok"]}',
      '{"type":"relation","from":"Dup","to":"Target","relationType":"visits","weight":42,"note":"keep-me"}',
      "not valid json at all {{{",
      "[1, 2, 3]",
      '{"type":"bookmark","url":"https://example.com","pinned":true}',
      '{"type":"entity","name":123,"entityType":"Bad","observations":[]}',
      '{"type":"relation","from":"Dup","to":null,"relationType":"bad"}',
    ];
    // Join with CRLF and NO trailing newline!
    const rawContent = lines.join("\r\n");

    const fOff = path.join(tmpDir, "kitchen-off.jsonl");
    const fBld = path.join(tmpDir, "kitchen-bld.jsonl");
    fs.writeFileSync(fOff, rawContent, "utf8");
    fs.writeFileSync(fBld, rawContent, "utf8");

    const off = startServer("official", process.execPath, [officialPath], fOff);
    const bld = startServer("blood", binPath, [], fBld);
    await off.init();
    await bld.init();

    // Read graph before edits
    const r0Off = await off.call("read_graph", {});
    const r0Bld = await bld.call("read_graph", {});
    assert.deepEqual(r0Bld.result, r0Off.result, "Initial read_graph mismatch on kitchen-sink file");

    // Mutate Dup via add_observations (must touch FIRST Dup and keep its extra fields!)
    const aOff = await off.call("add_observations", { observations: [{ entityName: "Dup", contents: ["added-obs"] }] });
    const aBld = await bld.call("add_observations", { observations: [{ entityName: "Dup", contents: ["added-obs"] }] });
    assert.deepEqual(aBld.result, aOff.result, "add_observations mismatch on duplicate entity");

    // Create a new entity to trigger full save
    const cOff = await off.call("create_entities", { entities: [{ name: "NewOne", entityType: "Note", observations: ["fresh"] }] });
    const cBld = await bld.call("create_entities", { entities: [{ name: "NewOne", entityType: "Note", observations: ["fresh"] }] });
    assert.deepEqual(cBld.result, cOff.result, "create_entities mismatch");

    // Delete observation on Dup
    const dOff = await off.call("delete_observations", { deletions: [{ entityName: "Dup", observations: ["first"] }] });
    const dBld = await bld.call("delete_observations", { deletions: [{ entityName: "Dup", observations: ["first"] }] });
    assert.deepEqual(dBld.result, dOff.result, "delete_observations mismatch");

    await off.close();
    await bld.close();

    const savedOff = fs.readFileSync(fOff, "utf8");
    const savedBld = fs.readFileSync(fBld, "utf8");
    assert.equal(savedBld, savedOff, `Kitchen-sink saved files differ!\nOFF:\n${savedOff}\nBLD:\n${savedBld}`);
    // Verify every unreadable line and extra field survived
    assert(savedBld.includes("not valid json at all {{{"), "Broken JSON line lost");
    assert(savedBld.includes('{"type":"bookmark","url":"https://example.com","pinned":true}'), "Unknown type line lost");
    assert(savedBld.includes('"createdAt":"2026-01-01"'), "Entity extra field lost");
    assert(savedBld.includes('"weight":42'), "Relation extra field lost");
    assert(savedBld.includes("\uFEFF"), "BOM line lost");
    assert(savedBld.includes('"extra2":true'), "Second duplicate entity lost");
    passed++;
    console.log("PASS 1: Kitchen-sink file (BOM, CRLF, no trailing LF, broken/unknown/invalid lines, extra fields, duplicate names) matched official byte-for-byte");
  }

  // 2. Invalid UTF-8 bytes: brisk-memory MUST refuse and leave original bytes untouched
  {
    const fBad = path.join(tmpDir, "invalid-utf8.jsonl");
    const badBytes = Buffer.concat([
      Buffer.from('{"type":"entity","name":"Good","entityType":"T","observations":["ok"]}\n', "utf8"),
      Buffer.from([0xff, 0xfe, 0x80, 0x81, 0x0a]),
    ]);
    fs.writeFileSync(fBad, badBytes);

    const bld = startServer("blood", binPath, [], fBad);
    await bld.init();
    const r = await bld.call("read_graph", {});
    assert.equal(r.result?.isError, true, "Expected read_graph to refuse invalid UTF-8");
    const w = await bld.call("create_entities", { entities: [{ name: "X", entityType: "T", observations: [] }] });
    assert.equal(w.result?.isError, true, "Expected create_entities to refuse invalid UTF-8");
    await bld.close();

    const after = fs.readFileSync(fBad);
    assert(badBytes.equals(after), "Invalid UTF-8 file was modified!");
    passed++;
    console.log("PASS 2: Invalid UTF-8 refused on read & write; exact bytes preserved unchanged");
  }

  // 3. Read-only file: brisk-memory MUST refuse writes and leave file read-only & untouched
  {
    const fRo = path.join(tmpDir, "readonly.jsonl");
    const initial = '{"type":"entity","name":"Keep","entityType":"T","observations":["ro"]}\n';
    fs.writeFileSync(fRo, initial, "utf8");
    fs.chmodSync(fRo, 0o444);
    try {
      const bld = startServer("blood", binPath, [], fRo);
      await bld.init();
      const r = await bld.call("read_graph", {});
      assert.equal(r.result?.isError ?? false, false, "Read-only file should still be readable");
      const w = await bld.call("create_entities", { entities: [{ name: "New", entityType: "T", observations: [] }] });
      assert.equal(w.result?.isError, true, "Expected write to read-only file to be refused");
      await bld.close();
      assert.equal(fs.readFileSync(fRo, "utf8"), initial, "Read-only file contents changed!");
      // Check mode is still read-only
      const st = fs.statSync(fRo);
      assert.equal(st.mode & 0o200, 0, "Read-only bit was cleared!");
      passed++;
      console.log("PASS 3: Read-only file readable, write refused, contents & read-only attribute preserved");
    } finally {
      fs.chmodSync(fRo, 0o666);
    }
  }

  // 4. Symlink behavior (if OS permits symlink creation without admin)
  {
    const targetOff = path.join(tmpDir, "sym-target-off.jsonl");
    const linkOff = path.join(tmpDir, "sym-link-off.jsonl");
    const targetBld = path.join(tmpDir, "sym-target-bld.jsonl");
    const linkBld = path.join(tmpDir, "sym-link-bld.jsonl");
    const seed = '{"type":"entity","name":"SymNode","entityType":"T","observations":["from-target"]}\n';
    fs.writeFileSync(targetOff, seed, "utf8");
    fs.writeFileSync(targetBld, seed, "utf8");
    let createdSymlink = false;
    try {
      fs.symlinkSync(targetOff, linkOff);
      fs.symlinkSync(targetBld, linkBld);
      createdSymlink = true;
    } catch (err) {
      console.log(`SKIP 4: Symlink test skipped (host requires privilege to create symlinks: ${err.code})`);
    }
    if (createdSymlink) {
      const off = startServer("official", process.execPath, [officialPath], linkOff);
      const bld = startServer("blood", binPath, [], linkBld);
      await off.init();
      await bld.init();
      const rOff = await off.call("read_graph", {});
      const rBld = await bld.call("read_graph", {});
      assert.deepEqual(rBld.result, rOff.result, "Symlink read mismatch");
      const wOff = await off.call("create_entities", { entities: [{ name: "AfterSym", entityType: "T", observations: [] }] });
      const wBld = await bld.call("create_entities", { entities: [{ name: "AfterSym", entityType: "T", observations: [] }] });
      assert.deepEqual(wBld.result, wOff.result, "Symlink write mismatch");
      await off.close();
      await bld.close();
      assert.equal(fs.lstatSync(linkBld).isSymbolicLink(), fs.lstatSync(linkOff).isSymbolicLink(), "Symlink replacement behavior differed");
      assert.equal(fs.readFileSync(linkBld, "utf8"), fs.readFileSync(linkOff, "utf8"));
      passed++;
      console.log(`PASS 4: Symlink read & save matched official (post-save isSymbolicLink=${fs.lstatSync(linkBld).isSymbolicLink()})`);
    }
  }

  console.log(`EDGE FILE TESTS PASSED (${passed} passed)`);
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
