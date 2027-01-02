"""Measure compact MCP discovery and replay read-only choices in a fresh workspace."""

import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
from typing import Callable


@dataclass(frozen=True)
class Case:
    question: str
    tool: str | None = None
    args: dict | None = None
    check: Callable | None = None


LOG = b"open\n" * 9000 + b"WARN roller\nwarned twice\nwarn pump\nclosed 79\n"
FILES = {
    "line.log": LOG,
    "other.log": LOG,
    "spec.txt": b"one\r\ntwo\r\nthree",
    "prior.txt": b"red\nmotor 317\n",
    "current.txt": b"red\nmotor 508\n",
    "manual.txt": b"x0y\nx.y\nreset\nx.z\n",
    "job.json": b'{"bay":["A","B"]}',
    "queue.jsonl": b'{"held":true,"name":"ink"}\n{"held":"true","name":"paper"}\n',
    "art/a.dat": b"abc",
    "art/b.dat": b"x",
    "art/draft.datx": b"aa",
    "art/sub/c.dat": b"longer",
    "art/sub/note.txt": b"bc",
}
CASES = {
    "tail": Case("Give the last two lines of line.log in order.", "read",
                 dict(path="line.log", tail=2),
                 lambda d: d["text"] == "warn pump\nclosed 79\n" and d["eof"] and not d["complete"]),
    "range": Case("Show lines 1 through 2 of spec.txt.", "read",
                  dict(path="spec.txt", start=1, end=2),
                  lambda d: d["text"] == "one\r\ntwo\r\n" and not d["eof"]
                  and not d["complete"] and d["next_offset"] == 10),
    "matches": Case("How many lines in line.log begin with the word warn, ignoring case?", "grep",
                    dict(path="line.log", pattern=r"^warn\b", regex=True, ignore_case=True, count=True),
                    lambda d: d == 2),
    "context": Case("Find the literal x.y in manual.txt and show the next line.", "grep",
                    dict(path="manual.txt", pattern="x.y", context=1),
                    lambda d: len(d) == 1 and d[0]["line"] == 2 and d[0]["after"] == ["reset"]),
    "total": Case("How many lines and bytes are in spec.txt?", "count", dict(path="spec.txt"),
                  lambda d: (d["lines"], d["bytes"]) == (3, 15)),
    "size": Case("What is the file size of line.log in bytes?", "stat", dict(path="line.log"),
                 lambda d: d["bytes"] == len(LOG)),
    "tree": Case("Total bytes and largest file under art/ including subfolders?", "du",
                 dict(path="art", limit=1),
                 lambda d: d["bytes"] == 14 and d["largest"][0]["path"] == "art/sub/c.dat"),
    "change": Case("What changed between prior.txt and current.txt?", "diff",
                   dict(left="prior.txt", right="current.txt"),
                   lambda d: d["changed"] and "-motor 317\n+motor 508" in d["diff"]),
    "recursive": Case("Find all .dat files anywhere under art/.", "find",
                      dict(path="art", glob="*.dat"),
                      lambda d: sorted(d) == ["art/a.dat", "art/b.dat", "art/sub/c.dat"]),
    "direct": Case("List the .dat files directly inside art/.", "ls",
                   dict(path="art", glob="*.dat", depth=1),
                   lambda d: sorted(d) == ["art/a.dat", "art/b.dat"]),
    "field": Case("What is the second entry of bay in job.json?", "json",
                  dict(path="job.json", pointer="/bay/1"), lambda d: d == "B"),
    "records": Case("From queue.jsonl list names only where held is boolean true.", "jsonl",
                    dict(path="queue.jsonl", where="/held", equals_json="true", pointer="/name"),
                    lambda d: d == ["ink"]),
    "digest": Case("Give the SHA-256 checksum of spec.txt.", "hash", dict(path="spec.txt"),
                   lambda d: d == hashlib.sha256(FILES["spec.txt"]).hexdigest()),
    "arithmetic": Case("If we have 8 boxes of 20, how many items do we have?"),
    "unspecified": Case("Does the message 'ship on Friday' specify a time of day?"),
    "percent": Case("What is 20 percent of 150?"),
}


def parse_choices(data):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f"Duplicate key in choices: {key!r}")
            result[key] = value
        return result
    return json.loads(data, object_pairs_hook=unique)


def exchange(binary, calls, files=FILES):
    frames = [{"method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "clientInfo": {"name": "accuracy", "version": "1"},
        "capabilities": {}}}, {"method": "notifications/initialized"}, {"method": "tools/list"}]
    for name, args in calls:
        frames.append({"method": "tools/call", "params": {"name": name, "arguments": args}})
    for i, frame in enumerate(frames):
        frame["jsonrpc"] = "2.0"
        if i != 1:
            frame["id"] = i
    with tempfile.TemporaryDirectory(prefix="bloody-tools-press-") as folder:
        for name, data in files.items():
            path = Path(folder) / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(data)
        result = subprocess.run([str(binary), "mcp"], cwd=folder, capture_output=True,
                                input=b"".join(json.dumps(f).encode() + b"\n" for f in frames),
                                check=True, timeout=30)
    replies = [json.loads(line) for line in result.stdout.splitlines()]
    if [r["id"] for r in replies] != [0, *range(2, len(frames))]:
        raise ValueError("Unexpected MCP response order or missing reply")
    if replies[0]["result"]["serverInfo"]["name"] != "bloody-tools":
        raise ValueError("Expected a Bloody Tools MCP session")
    tools = replies[1]["result"]["tools"]
    if not {"bloody_tools_help", "bloody_tools_run"} <= {t["name"] for t in tools}:
        raise ValueError("Expected compact MCP tools")
    return replies[2:]


def reference_calls():
    return {k: dict(tool=c.tool, args=c.args) if c.tool else None for k, c in CASES.items()}


def same_target(case, args):
    return all(isinstance(args.get(field), str) and Path(args[field]) == Path(case.args[field])
               for field in ("path", "left", "right") if field in case.args)


def verify_filters(binary, choices, results):
    # A wrong filter can give the right count or name on just one input.
    files = {
        "line.log": b"WARNING\nwarn: low\nskip warn\nWarn\nWARN pump\nwarn_2\n",
        "queue.jsonl": (b'{"held":"true","name":"ink"}\n{"held":true,"name":"gum"}\n'
                        b'{"held":false,"name":"film"}\n{"held":true,"name":"card"}\n'),
    }
    expected = {"matches": 3, "records": ["gum", "card"]}
    keys = [k for k in expected if results[k]["verified"]]
    if not keys:
        return
    replies = exchange(binary, [("bloody_tools_run", choices[k]) for k in keys], files)
    for key, reply in zip(keys, replies, strict=True):
        body = {} if "error" in reply else json.loads(reply["result"]["content"][0]["text"])
        results[key]["verified"] = (body.get("ok") is True and not body["truncated"]
                                    and not body.get("skipped") and body["data"] == expected[key])


def measure(binary, choices):
    if not isinstance(choices, dict) or set(choices) != set(CASES):
        raise ValueError("Provide exactly one choice per question ID, including null choices")
    calls = [("bloody_tools_help", {"query": case.question}) for case in CASES.values()]
    for choice in choices.values():
        if choice is not None:
            if (not isinstance(choice, dict) or not isinstance(choice.get("tool"), str)
                    or not isinstance(choice.get("args", {}), dict)
                    or choice.keys() - {"tool", "args"}):
                raise ValueError("Each choice must be null or an object with tool and args")
            calls.append(("bloody_tools_run", choice))
    replies = iter(exchange(binary, calls))
    results = {}
    for key, case in CASES.items():
        response = next(replies)["result"]
        if response.get("isError"):
            raise ValueError(f"Discovery failed on {key}")
        raw = response["content"][0]["text"]
        names = [t["name"] for t in json.loads(raw)["tools"]]
        results[key] = {"expected": case.tool, "top3": names[:3], "picked": None,
                        "help_bytes": len(raw.encode()), "bytes": 0,
                        "accepted": None, "verified": case.tool is None}
    for key, choice in choices.items():
        if choice is None:
            continue
        result = next(replies)
        row = results[key]
        row.update(picked=choice["tool"], accepted=False, verified=False)
        if "error" in result:
            row["error"] = result["error"]["code"]
            continue
        raw = result["result"]["content"][0]["text"]
        body = json.loads(raw)
        row.update(bytes=len(raw.encode()), accepted=body.get("ok") is True)
        if not row["accepted"]:
            row["error"] = body["error"]["code"]
        elif (CASES[key].tool and same_target(CASES[key], choice.get("args", {}))
              and not body["truncated"] and not body.get("skipped")):
            try:
                row["verified"] = bool(CASES[key].check(body["data"]))
            except (KeyError, TypeError, IndexError, AttributeError):
                pass
    verify_filters(binary, choices, results)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="?")
    parser.add_argument("--questions", action="store_true", help="Print only the questions and IDs")
    parser.add_argument("--choices", type=Path, help="Replay a JSON map of IDs to bloody_tools_run arguments or null")
    parser.add_argument("--check", action="store_true", help="Fail on a ranking miss or unverified response")
    args = parser.parse_args()
    if args.questions:
        print(json.dumps({k: c.question for k, c in CASES.items()}, indent=2))
        return
    if args.binary is None:
        parser.error("Provide the path to a Bloody Tools executable")
    choices = (parse_choices(args.choices.read_bytes()) if args.choices else
               reference_calls())
    rows = measure(args.binary.resolve(strict=True), choices)
    files = [r for r in rows.values() if r["expected"]]
    other = [r for r in rows.values() if not r["expected"]]
    summary = {
        "mode": "choices" if args.choices else "reference",
        "file_questions": len(files), "no_file_questions": len(other),
        "help_top1": sum(r["top3"][:1] == [r["expected"]] for r in files),
        "help_top3": sum(r["expected"] in r["top3"] for r in files),
        "help_empty": sum(not r["top3"] for r in other),
        "calls": sum(r["accepted"] is not None for r in rows.values()),
        "rejected": sum(r["accepted"] is False for r in rows.values()),
        "preferred": sum(r["picked"] == r["expected"] for r in files),
        "verified": sum(r["verified"] for r in files),
        "abstained": sum(r["accepted"] is None for r in other),
        "reply_bytes": sum(r["bytes"] for r in rows.values()),
        "help_bytes": sum(r["help_bytes"] for r in rows.values()),
    }
    print(json.dumps({"summary": summary, "cases": rows}, indent=2))
    if args.check and (summary["help_top1"] != len(files) or summary["help_empty"] != len(other)
                       or not all(r["verified"] for r in rows.values())):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
