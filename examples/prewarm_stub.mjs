#!/usr/bin/env node
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);
const options = { name: "prewarm-stub", delayMs: 0, allocMb: 0, tools: [], log: null };
for (let i = 0; i < args.length; i += 1) {
    const key = args[i];
    const value = args[i + 1];
    if (key === "--name") options.name = value ?? options.name;
    else if (key === "--delay-ms") options.delayMs = Number(value) || 0;
    else if (key === "--alloc-mb") options.allocMb = Number(value) || 0;
    else if (key === "--tools") options.tools = (value ?? "").split(",").map(s => s.trim()).filter(Boolean);
    else if (key === "--log") options.log = value ?? null;
    else continue;
    i += 1;
}

const log = line => {
    if (!options.log) return;
    appendFileSync(options.log, `${new Date().toISOString()} ${line}\n`);
};

let held = null;
const send = msg => {
    process.stdout.write(`${JSON.stringify(msg)}\n`);
};

const toolList = () => options.tools.map(name => ({
    name,
    description: `Synthetic prewarm stub tool ${name}`,
    inputSchema: { type: "object", properties: {} }
}));

const handle = msg => {
    if (!msg || typeof msg !== "object") return;
    const { id, method, params } = msg;
    if (typeof method !== "string") return;
    if (id === undefined || id === null) {
        if (method === "notifications/initialized") log("initialized");
        return;
    }
    if (method === "initialize") {
        send({
            jsonrpc: "2.0",
            id,
            result: {
                protocolVersion: "2025-11-25",
                capabilities: { tools: {} },
                serverInfo: { name: options.name, version: "0.1.0" }
            }
        });
        return;
    }
    if (method === "ping") {
        send({ jsonrpc: "2.0", id, result: {} });
        return;
    }
    if (method === "tools/list") {
        send({ jsonrpc: "2.0", id, result: { tools: toolList() } });
        return;
    }
    if (method === "tools/call") {
        const name = params?.name ?? "";
        log(`call:${name}`);
        if (!options.tools.includes(name)) {
            send({ jsonrpc: "2.0", id, error: { code: -32602, message: `Unknown tool: ${name}` } });
            return;
        }
        send({
            jsonrpc: "2.0",
            id,
            result: {
                content: [{ type: "text", text: `stub:${options.name}:${name}` }],
                isError: false
            }
        });
        return;
    }
    send({ jsonrpc: "2.0", id, error: { code: -32601, message: "Method not found" } });
};

log("start");

const delay = Math.max(0, options.delayMs);
if (options.allocMb > 0) {
    held = Buffer.alloc(options.allocMb * 1024 * 1024);
    for (let offset = 0; offset < held.length; offset += 4096) held[offset] = offset & 0xff;
}

let stopped = false;
const shutdown = () => {
    if (stopped) return;
    stopped = true;
    log("stop");
    if (held) {
        held = null;
    }
    process.exit(0);
};

process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
process.stdin.on("end", shutdown);
process.stdin.on("close", shutdown);

setTimeout(() => {
    if (stopped) return;
    log("ready");
    const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
    rl.on("line", line => {
        const text = line.trim();
        if (!text) return;
        let msg;
        try {
            msg = JSON.parse(text);
        } catch {
            send({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error" } });
            return;
        }
        handle(msg);
    });
    rl.on("close", shutdown);
}, delay);
