"""Check the accuracy scorer against a built Bloody Tools executable and deliberately bad choices."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile

import measure_accuracy as accuracy


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    choices = accuracy.reference_calls()
    rows = accuracy.measure(binary, choices)
    assert all(row["verified"] for row in rows.values())

    coincidental = dict(choices)
    coincidental["matches"] = dict(tool="grep", args=dict(
        path="line.log", pattern="pump|roller", regex=True, count=True))
    coincidental["records"] = dict(tool="jsonl", args=dict(
        path="queue.jsonl", where="/name", eq="ink", pointer="/name"))
    coincidental["recursive"] = dict(tool="find", args=dict(path="art"))
    coincidental["direct"] = dict(tool="find", args=dict(path="art", depth=1))
    coincidental["context"] = dict(tool="grep", args=dict(
        path="manual.txt", pattern=".", context=1))
    rows = accuracy.measure(binary, coincidental)
    for key in ("matches", "records", "recursive", "direct", "context"):
        assert rows[key]["accepted"] and not rows[key]["verified"], key

    try:
        accuracy.parse_choices(b'{"tail":null,"tail":null}')
    except ValueError as e:
        assert "duplicate" in str(e).lower()
    else:
        raise AssertionError("Duplicate question ID accepted")

    choices["size"] = {"tool": "stat", "args": {"path": "other.log"}}
    choices["matches"] = {"tool": "count", "args": {"path": "line.log", "pattern": "warn"}}
    choices["range"] = {"tool": "read", "args": {"path": "spec.txt", "start": 1, "end": 2, "bytes": 2}}
    choices["tail"] = None
    choices["direct"] = {"tool": "find", "args": {"path": "art", "depth": 1, "glob": "*.dat"}}
    choices["percent"] = {"tool": "ls", "args": {}}
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "choices.json"
        path.write_text(json.dumps(dict(reversed(list(choices.items())))), encoding="utf-8")
        result = subprocess.run([sys.executable, str(Path(accuracy.__file__)), str(binary),
                                 "--choices", str(path), "--check"],
                                stdout=subprocess.PIPE, timeout=45)
    assert result.returncode == 1
    report = json.loads(result.stdout)
    rows = report["cases"]
    assert rows["size"]["accepted"] and not rows["size"]["verified"]
    assert not rows["matches"]["accepted"] and not rows["matches"]["verified"]
    assert rows["range"]["accepted"] and not rows["range"]["verified"]
    assert rows["tail"]["accepted"] is None and not rows["tail"]["verified"]
    assert rows["direct"]["verified"] and rows["direct"]["picked"] == "find"
    assert rows["percent"]["accepted"] and not rows["percent"]["verified"]
    assert report["summary"]["verified"] == 9 and report["summary"]["abstained"] == 2
    print("Reference, alternate, wrong target, wrong filter, duplicate, invalid, clipped, missing and extra choices passed.")


if __name__ == "__main__":
    main()
