// Accept either benchmark's JSON on stdin.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const { runs } = JSON.parse(readFileSync(0, "utf8").replace(/^\uFEFF/, ""));
assert(Array.isArray(runs) && runs.length > 0);
const groups = new Map();
for (const run of runs) {
  const name = run.kind ?? ["before", "after"][run.side];
  assert(["before", "after", "legacy", "native", "blood"].includes(name));
  const data = { ...run.samples };
  if (run.payload) data.bytes = run.payload;
  assert(Object.keys(data).length > 0);
  for (const [key, samples] of Object.entries(data)) {
    assert(/^[a-zA-Z]+$/.test(key));
    assert(Array.isArray(samples) && samples.length > 0 && samples.every(n => Number.isFinite(n) && n >= 0));
    const label = name + " | " + key;
    if (!groups.has(label)) groups.set(label, []);
    groups.get(label).push(samples);
  }
}

function quantile(values, p = 0.5) {
  return values.toSorted((a, b) => a - b)[Math.floor(values.length * p)];
}

console.log("| Path | Metric | Runs | Median | Low | High | P95 |");
console.log("|---|---|---:|---:|---:|---:|---:|");
for (const [label, series] of groups) {
  const medians = series.map(values => quantile(values));
  const stats = [quantile(medians), Math.min(...medians), Math.max(...medians), quantile(series.flat(), 0.95)];
  console.log("| " + label + " | " + series.length + " | " + stats.map(n => n.toFixed(3)).join(" | ") + " |");
}
