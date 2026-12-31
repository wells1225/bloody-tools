// node examples/search.mjs BLOODY_TOOLS QUESTIONS.jsonl [CATALOG.json]
// Optional flat fixture: [{id,name,description,parameters}]. No server is started.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";

const [, , binary, questions, fixture] = process.argv;
const read = path => readFileSync(path, "utf8").replace(/^\uFEFF/, "");
const tools = fixture ? JSON.parse(read(fixture)) : [];
const ids = new Map(tools.map(t => [t.name, t.id]));
const servers = Object.create(null);
for (const { name, description, parameters } of tools) {
    const split = name.indexOf("__");
    if (split < 0) continue;
    const alias = name.slice(0, split);
    const id = name.slice(split + 2);
    const server = servers[alias] ??= {
        server_name: alias, command: resolve(binary), allow: [], tools: Object.create(null)
    };
    server.allow.push(id);
    const properties = Object.fromEntries(parameters.map(key => [key, {}]));
    server.tools[id] = { name: id, description, inputSchema: { type: "object", properties } };
}

const dir = mkdtempSync(join(tmpdir(), "bloody-tools-search-"));
try {
    const args = ["--json"];
    if (Object.keys(servers).length) {
        const file = join(dir, "catalog.json");
        writeFileSync(file, JSON.stringify({ version: 1, servers }));
        args.push("--catalog", file);
    }
    for (const line of read(questions).split(/\r?\n/).filter(s => s.trim())) {
        const { query, expect } = JSON.parse(line);
        const rows = JSON.parse(execFileSync(binary, [...args, "tools", "--", query], { windowsHide: true }));
        const top = rows.tools.slice(0, 3).map(t => ids.get(t.name) ?? t.name);
        console.log(JSON.stringify({ query, expect, top }));
    }
} finally {
    rmSync(dir, { recursive: true });
}
