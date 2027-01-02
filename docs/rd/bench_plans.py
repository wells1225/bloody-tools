"""Deterministic 64-question MCP benchmark: Plain calls vs Verified Tool Plans.

Replays all 8 synthetic blocks (64 questions: 48 file tasks + 16 controls) from
benchmark-inputs.zip against the real release bloody-tools executable over stdio MCP.
Zero approval prompts, zero live player files, isolated temporary workspaces.

Usage:
  python docs/rd/bench_plans.py \
      --bin target/release/bloody-tools.exe \
      --zip PATH/TO/benchmark-inputs.zip \
      --blood-src PATH/TO/blood-data-dir \
      [--blood-compiler PATH/TO/blood.exe] \
      [--trials 5]
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import tempfile
import time
import zipfile
from pathlib import Path

BLOOD_TOOLS = {"csv", "toml", "sort", "array", "fuzzy", "yaml", "markdown"}
EXT = ".exe" if os.name == "nt" else ""


def stage_blood_dir(src: Path, dest: Path) -> Path:
    dest.mkdir(parents=True, exist_ok=True)
    mapping = {
        f"bcsv{EXT}": f"bcsv{EXT}",
        f"bfzf{EXT}": f"bfzf{EXT}",
        f"bjq{EXT}": f"bjq{EXT}",
        f"bsort{EXT}": f"bsort{EXT}",
        f"btoml{EXT}": f"btoml{EXT}",
        f"bloody-tools-yaml{EXT}": f"bloody-tools-yaml{EXT}",
        f"bloody-tools-markdown{EXT}": f"bloody-tools-markdown{EXT}",
    }
    alt = {
        f"bloody-tools-yaml{EXT}": f"brisk-yaml{EXT}",
        f"bloody-tools-markdown{EXT}": f"brisk-markdown{EXT}",
    }
    for dst_name, src_name in mapping.items():
        candidate = src / src_name
        if not candidate.exists() and dst_name in alt:
            candidate = src / alt[dst_name]
        if not candidate.exists():
            raise FileNotFoundError(f"Missing Blood utility {src_name} in {src}")
        shutil.copy2(candidate, dest / dst_name)
    return dest


def mcp_session(exe: Path, root: Path, extra_flags: list[str], calls: list[tuple[str, dict]]) -> tuple[list[dict], int, int, int, float]:
    frames = [
        {
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "clientInfo": {"name": "rd-bench-plans", "version": "1"},
                "capabilities": {},
            },
        },
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}},
    ]
    req_bytes = 0
    for idx, (tool_name, arguments) in enumerate(calls, start=2):
        msg = {
            "jsonrpc": "2.0",
            "id": idx,
            "method": "tools/call",
            "params": {"name": tool_name, "arguments": arguments},
        }
        req_bytes += len(json.dumps(msg, separators=(",", ":")).encode("utf-8"))
        frames.append(msg)

    wire = ("\n".join(json.dumps(f, separators=(",", ":")) for f in frames) + "\n").encode("utf-8")
    cmd = [str(exe), "--root", str(root), *extra_flags, "mcp"]
    env = dict(os.environ, BLOOD_JOBS="2", BLOOD_THREADS="2")
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        input=wire,
        capture_output=True,
        timeout=60,
        env=env,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if proc.returncode != 0 or proc.stderr:
        raise RuntimeError(
            f"MCP failed (rc={proc.returncode}): {proc.stderr.decode('utf-8', 'replace')}"
        )
    responses = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    list_bytes = len(json.dumps(responses[1]["result"], separators=(",", ":")).encode("utf-8"))
    reply_bytes = 0
    parsed_replies = []
    for resp in responses[2:]:
        if "error" in resp:
            raise RuntimeError(f"JSON-RPC error: {resp['error']}")
        res = resp["result"]
        if res.get("isError"):
            raise RuntimeError(f"MCP tool error: {res}")
        text = res["content"][0]["text"]
        reply_bytes += len(text.encode("utf-8"))
        parsed_replies.append(json.loads(text))
    return parsed_replies, list_bytes, req_bytes, reply_bytes, elapsed_ms


def scope_patterns_for_block(items: list[dict]) -> list[str]:
    patterns: list[str] = []
    for item in items:
        tool = item["preferred"]
        if not tool:
            continue
        args = item["first_arguments"]
        for key in ("path", "left", "right"):
            if key in args:
                p = args[key]
                pat = f"{p}/**" if tool in ("find", "ls", "du", "fuzzy") else p
                if pat not in patterns:
                    patterns.append(pat)
    return patterns


def compact_projection(item: dict, step_id: str) -> dict:
    qid = item["id"]
    tool = item["preferred"]
    if qid in ("5.6", "7.2"):
        return {"$last": {"$nonblank_lines": {"$ref": f"{step_id}.data.text"}}}
    if qid == "7.7":
        return {
            "$trim": {
                "$coalesce": [
                    {"$ref": f"{step_id}_full.data.text"},
                    {"$ref": f"{step_id}.data[0].after[0]"},
                ]
            }
        }
    if tool == "read":
        return {"$trim": {"$ref": f"{step_id}.data.text"}}
    if tool == "grep":
        if item["first_arguments"].get("count"):
            return {"$ref": f"{step_id}.data"}
        return {
            "line": {"$ref": f"{step_id}.data[0].line"},
            "text": {"$ref": f"{step_id}.data[0].text"},
            "after": {"$ref": f"{step_id}.data[0].after[0]"},
        }
    if tool == "csv":
        act = item["first_arguments"].get("action")
        if act == "stats":
            q = item["question"].lower()
            field = "mean" if "mean" in q else "max" if "maximum" in q else "sum"
            return {"$ref": f"{step_id}.data.{field}"}
        return {"$trim": {"$ref": f"{step_id}.data"}}
    if tool == "markdown":
        if item["first_arguments"].get("action") == "outline":
            return {"$pluck": [{"$ref": f"{step_id}.data"}, "title"]}
        return {"$trim": {"$ref": f"{step_id}.data.text"}}
    if tool == "diff":
        return {"$trim": {"$ref": f"{step_id}.data.diff"}}
    if tool == "count":
        return {
            "lines": {"$ref": f"{step_id}.data.lines"},
            "bytes": {"$ref": f"{step_id}.data.bytes"},
        }
    if tool == "stat":
        return {"$ref": f"{step_id}.data.bytes"}
    if tool == "du":
        return {
            "bytes": {"$ref": f"{step_id}.data.bytes"},
            "largest": {"$ref": f"{step_id}.data.largest[0].path"},
        }
    if tool == "sort":
        return {"$nonblank_lines": {"$ref": f"{step_id}.data"}}
    return {"$ref": f"{step_id}.data"}


def build_block_plan(block: str, items: list[dict]) -> dict:
    file_items = [it for it in items if it["preferred"] is not None]
    needs = []
    if any(it["preferred"] not in BLOOD_TOOLS for it in file_items):
        needs.append("read")
    if any(it["preferred"] in BLOOD_TOOLS for it in file_items):
        needs.append("blood")

    par_steps = []
    post_steps = []
    output = {}

    for it in file_items:
        sid = "q" + it["id"].replace(".", "_")
        args = dict(it["first_arguments"])
        # For 5.6 / 7.2, read a short tail and project last nonblank line in-plan.
        if it["id"] in ("5.6", "7.2"):
            args["tail"] = max(int(args.get("tail", 1)), 4)
        par_steps.append({"id": sid, "op": "call", "tool": it["preferred"], "args": args})

        # Block 7.7: automatic in-plan conditional reread if context_clipped is true!
        if it["id"] == "7.7":
            next_line = {"$add": [{"$ref": f"{sid}.data[0].line"}, 1]}
            post_steps.append(
                {
                    "id": f"{sid}_fix",
                    "op": "if",
                    "cond": {"$coalesce": [{"$ref": f"{sid}.data[0].context_clipped"}, False]},
                    "then": [
                        {
                            "id": f"{sid}_full",
                            "op": "call",
                            "tool": "read",
                            "args": {
                                "path": args["path"],
                                "start": next_line,
                                "end": next_line,
                            },
                        }
                    ],
                }
            )
        output[it["id"]] = compact_projection(it, sid)

    steps = [{"id": f"b{block}_par", "op": "parallel", "steps": par_steps}, *post_steps]
    return {
        "version": 1,
        "needs": needs,
        "scope": {"paths": scope_patterns_for_block(file_items)},
        "limits": {"max_calls": len(file_items) + len(post_steps), "max_output_bytes": 16384},
        "steps": steps,
        "output": output,
    }


def check_evidence(item: dict, value) -> bool:
    ans = item["answer"]
    qid = item["id"]
    text = json.dumps(value, ensure_ascii=False) if not isinstance(value, str) else value
    low = text.lower()
    if qid in ("2.3", "7.6"):
        parts = re.split(r"\s*(?:->|\|)\s*", ans)
        return all(p.lower() in low for p in parts)
    if qid == "2.7":
        return "6" in low and "36" in low
    if qid == "3.2":
        return all(tok in low for tok in ("mauve", "b9", "r7", "green", "s3", "y5", "ash", "k2"))
    if qid == "3.7":
        return all(tok in low for tok in ("beech", "12", "larch", "17"))
    if qid == "3.5":
        return "93" in low and "lime.txt" in low
    parts = [p.strip() for p in ans.split("|")]
    return all(p.lower() in low for p in parts)


def run_plain_all(exe: Path, ws_root: Path, blood_dir: Path, by_block: dict[str, list[dict]]) -> dict:
    total_calls = 0
    total_list_bytes = 0
    total_req_bytes = 0
    total_reply_bytes = 0
    total_ms = 0.0
    passed = 0

    for block, items in sorted(by_block.items()):
        root = ws_root / block
        file_items = [it for it in items if it["preferred"] is not None]
        calls = []
        for it in file_items:
            op = it["preferred"]
            args = dict(it["first_arguments"])
            if op in BLOOD_TOOLS:
                calls.append((f"bloody_tools_{op}", args))
            else:
                calls.append(("bloody_tools_run", {"tool": op, "args": args}))

        replies, lb, rb, rpb, ms = mcp_session(exe, root, ["--blood", str(blood_dir)], calls)
        total_calls += len(calls)
        total_list_bytes += lb
        total_req_bytes += rb
        total_reply_bytes += rpb
        total_ms += ms

        # Handle dynamic follow-up (Block 7.7 context_clipped requires a second round-trip!)
        for it, rep in zip(file_items, replies):
            if it.get("follow_up"):
                assert rep["data"][0].get("context_clipped") is True, f"Expected context_clipped on {it['id']}"
                fu = it["follow_up"]
                fu_replies, _, fu_rb, fu_rpb, fu_ms = mcp_session(
                    exe,
                    root,
                    ["--blood", str(blood_dir)],
                    [("bloody_tools_run", {"tool": fu["tool"], "args": fu["args"]})],
                )
                total_calls += 1
                total_req_bytes += fu_rb
                total_reply_bytes += fu_rpb
                total_ms += fu_ms
                rep = fu_replies[0]
            if check_evidence(it, rep["data"]):
                passed += 1
            else:
                raise AssertionError(f"Plain check failed for {it['id']}: {rep}")

    return {
        "mode": "plain_mcp_focused",
        "file_tasks_passed": passed,
        "controls_no_lookup": 16,
        "total_accuracy": passed + 16,
        "tool_calls": total_calls,
        "round_trips_min": 9,  # 8 primary blocks + 1 mandatory follow-up turn for 7.7
        "round_trips_serial": total_calls,
        "list_bytes": total_list_bytes,
        "req_bytes": total_req_bytes,
        "reply_bytes": total_reply_bytes,
        "wall_ms": round(total_ms, 2),
    }


def run_plans_all(
    exe: Path,
    ws_root: Path,
    blood_dir: Path,
    by_block: dict[str, list[dict]],
    blood_compiler: Path | None = None,
) -> dict:
    total_calls = 0
    total_list_bytes = 0
    total_req_bytes = 0
    total_reply_bytes = 0
    total_ms = 0.0
    verify_us_list = []
    exec_us_list = []
    passed = 0

    flags = ["--experimental-plans", "--blood", str(blood_dir)]
    if blood_compiler is not None:
        flags.extend(["--plan-blood-check", str(blood_compiler)])

    for block, items in sorted(by_block.items()):
        root = ws_root / block
        plan = build_block_plan(block, items)
        replies, lb, rb, rpb, ms = mcp_session(
            exe, root, flags, [("bloody_tools_plan", {"plan": plan})]
        )
        total_calls += 1
        total_list_bytes += lb
        total_req_bytes += rb
        total_reply_bytes += rpb
        total_ms += ms

        rep = replies[0]
        assert rep["ok"] is True, f"Plan failed on block {block}: {rep}"
        out = rep["data"]["output"]
        stats = rep["data"]["stats"]
        verify_us_list.append(stats["verify_us"])
        exec_us_list.append(stats["exec_us"])

        for it in items:
            if it["preferred"] is None:
                continue
            if check_evidence(it, out[it["id"]]):
                passed += 1
            else:
                raise AssertionError(f"Plan check failed for {it['id']}: {out[it['id']]}")

    return {
        "mode": "verified_plans_blood_witness" if blood_compiler else "verified_plans_rust",
        "file_tasks_passed": passed,
        "controls_no_lookup": 16,
        "total_accuracy": passed + 16,
        "tool_calls": total_calls,
        "round_trips_min": 8,  # 1 verified plan per block, including 7.7 conditional reread!
        "round_trips_serial": total_calls,
        "list_bytes": total_list_bytes,
        "req_bytes": total_req_bytes,
        "reply_bytes": total_reply_bytes,
        "wall_ms": round(total_ms, 2),
        "median_verify_us": int(statistics.median(verify_us_list)),
        "median_exec_us": int(statistics.median(exec_us_list)),
    }


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", type=Path, required=True)
    ap.add_argument("--zip", type=Path, required=True)
    ap.add_argument("--blood-src", type=Path, required=True)
    ap.add_argument("--blood-compiler", type=Path, default=None)
    ap.add_argument("--trials", type=int, default=5)
    args = ap.parse_args()

    exe = args.bin.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="bloody-rd-bench-") as tmp:
        tmp_path = Path(tmp)
        ws_root = tmp_path / "workspaces"
        blood_dir = stage_blood_dir(args.blood_src.resolve(strict=True), tmp_path / "blood-bin")

        with zipfile.ZipFile(args.zip) as zf:
            answers = json.loads(zf.read("evaluator/answers.json"))
            for member in zf.namelist():
                if member.startswith("workspaces/") and not member.endswith("/"):
                    target = tmp_path / member
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes(zf.read(member))

        by_block: dict[str, list[dict]] = {}
        for item in answers:
            by_block.setdefault(item["id"].split(".")[0], []).append(item)

        # Warmup once
        run_plain_all(exe, ws_root, blood_dir, by_block)
        run_plans_all(exe, ws_root, blood_dir, by_block)

        plain_runs = []
        plan_runs = []
        for i in range(args.trials):
            if i % 2 == 0:
                plain_runs.append(run_plain_all(exe, ws_root, blood_dir, by_block))
                plan_runs.append(run_plans_all(exe, ws_root, blood_dir, by_block))
            else:
                plan_runs.append(run_plans_all(exe, ws_root, blood_dir, by_block))
                plain_runs.append(run_plain_all(exe, ws_root, blood_dir, by_block))

        plain_summary = dict(plain_runs[0])
        plain_summary["wall_ms_median"] = round(statistics.median(r["wall_ms"] for r in plain_runs), 2)
        plain_summary["wall_ms_range"] = [
            round(min(r["wall_ms"] for r in plain_runs), 2),
            round(max(r["wall_ms"] for r in plain_runs), 2),
        ]

        plan_summary = dict(plan_runs[0])
        plan_summary["wall_ms_median"] = round(statistics.median(r["wall_ms"] for r in plan_runs), 2)
        plan_summary["wall_ms_range"] = [
            round(min(r["wall_ms"] for r in plan_runs), 2),
            round(max(r["wall_ms"] for r in plan_runs), 2),
        ]
        plan_summary["median_verify_us"] = int(statistics.median(r["median_verify_us"] for r in plan_runs))
        plan_summary["median_exec_us"] = int(statistics.median(r["median_exec_us"] for r in plan_runs))

        result = {
            "trials": args.trials,
            "questions": len(answers),
            "approval_prompts": 0,
            "plain_mcp_focused": plain_summary,
            "verified_plans_rust": plan_summary,
        }
        if args.blood_compiler:
            result["verified_plans_blood_witness"] = run_plans_all(
                exe, ws_root, blood_dir, by_block, args.blood_compiler.resolve(strict=True)
            )
        print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
