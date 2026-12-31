#!/usr/bin/env python3
"""Protocol parity test: bloody-tools-time vs live mcp-server-time 2026.12.25 over stdio.

Compares:
- tools/list across three --local-timezone values (UTC, America/Denver, Asia/Tokyo)
- get_current_time ("now", retrying if the second ticks between the two servers)
- get_time_ago (valid offsets, defaults, strict integer validation, huge overflow)
- convert_time (normal, defaults, date=null, short strptime forms, sub-seconds,
  LMT seconds, negative-DST zones, skipped times, repeated times, range errors)
- Exact server.py ToolError messages (including Python repr quoting)
- Unknown tool returns JSON-RPC -32602
- CLI options (--local-timezone bad name, --transport stdio/streamable-http, --version)
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import threading

os.environ["PYTHONTZPATH"] = ""

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
BLOODY_TOOLS_TIME_BIN = pathlib.Path(
    os.environ.get(
        "BLOODY_TOOLS_TIME_BIN",
        str(REPO_ROOT / "target" / ("bloody-tools-time.exe" if os.name == "nt" else "bloody-tools-time")),
    )
)


class McpClient:
    def __init__(self, cmd: list[str], env: dict[str, str] | None = None) -> None:
        run_env = os.environ.copy()
        run_env["PYTHONTZPATH"] = ""
        if env:
            run_env.update(env)
        self.proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=run_env,
            text=True,
            encoding="utf-8",
        )
        self._id = 0
        self._stderr_chunks: list[str] = []
        assert self.proc.stderr
        self._err_thread = threading.Thread(target=self._drain_stderr, daemon=True)
        self._err_thread.start()

    def _drain_stderr(self) -> None:
        assert self.proc.stderr
        while True:
            chunk = self.proc.stderr.read(4096)
            if not chunk:
                break
            self._stderr_chunks.append(chunk)

    def call(self, method: str, params: dict | None = None) -> dict:
        self._id += 1
        req: dict = {"jsonrpc": "2.0", "id": self._id, "method": method}
        if params is not None:
            req["params"] = params
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(json.dumps(req) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        assert line, f"Unexpected EOF waiting for reply to {method}"
        return json.loads(line)

    def notify(self, method: str, params: dict | None = None) -> None:
        msg: dict = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        assert self.proc.stdin
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def init(self) -> dict:
        res = self.call(
            "initialize",
            {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "protocol-test", "version": "1"},
            },
        )
        self.notify("notifications/initialized")
        return res

    def close(self) -> tuple[int, str]:
        assert self.proc.stdin
        self.proc.stdin.close()
        rc = self.proc.wait(timeout=10)
        self._err_thread.join(timeout=5)
        return rc, "".join(self._stderr_chunks)


def start_pair(tz: str) -> tuple[McpClient, McpClient]:
    ours = McpClient([str(BLOODY_TOOLS_TIME_BIN), "--local-timezone", tz])
    official = McpClient([sys.executable, "-X", "utf8", "-m", "mcp_server_time", "--local-timezone", tz])
    r_ours = ours.init()
    r_off = official.init()
    assert r_ours["result"]["serverInfo"] == {"name": "bloody-tools-time", "version": "0.1.0"}, r_ours
    assert r_off["result"]["serverInfo"]["name"] == "mcp-time", r_off
    return ours, official


def compare_tools_list(tz: str) -> None:
    ours, official = start_pair(tz)
    try:
        t_ours = ours.call("tools/list", {})["result"]["tools"]
        t_off = official.call("tools/list", {})["result"]["tools"]
        assert t_ours == t_off, (
            f"tools/list mismatch for --local-timezone {tz}:\n"
            f"  ours:     {json.dumps(t_ours, sort_keys=True)}\n"
            f"  official: {json.dumps(t_off, sort_keys=True)}"
        )
        # Also verify exact tool order
        assert [t["name"] for t in t_ours] == ["get_current_time", "convert_time", "get_time_ago"]
    finally:
        rc1, err1 = ours.close()
        rc2, _ = official.close()
        assert rc1 == 0 and rc2 == 0, f"Unexpected exit codes: ours={rc1}, off={rc2}"
        assert err1 == "", f"Expected empty stderr on healthy piped start, got {err1!r}"


def compare_now_call(ours: McpClient, official: McpClient, name: str, args: dict) -> None:
    """Call a 'now'-based tool on both servers; retry if the wall-clock second ticked."""
    for _ in range(5):
        r1 = ours.call("tools/call", {"name": name, "arguments": args})["result"]
        r2 = official.call("tools/call", {"name": name, "arguments": args})["result"]
        if r1["structuredContent"] == r2["structuredContent"]:
            assert r1["content"][0]["text"] == r2["content"][0]["text"]
            assert not r1.get("isError", False)
            return
    raise AssertionError(f"Clock-dependent mismatch for {name}({args}): ours={r1} off={r2}")


def compare_exact_call(ours: McpClient, official: McpClient, name: str, args: dict) -> None:
    r1 = ours.call("tools/call", {"name": name, "arguments": args})
    r2 = official.call("tools/call", {"name": name, "arguments": args})
    if "error" in r2:
        assert "error" in r1, f"Expected protocol error for {name}, got {r1}"
        assert r1["error"]["code"] == r2["error"]["code"] == -32602, (r1, r2)
        return
    res1, res2 = r1["result"], r2["result"]
    is_err1 = bool(res1.get("isError", False))
    is_err2 = bool(res2.get("isError", False))
    assert is_err1 == is_err2, f"isError mismatch for {name}({args}): ours={res1} off={res2}"
    if is_err2:
        assert res1["content"][0]["text"] == res2["content"][0]["text"], (
            f"Error text mismatch for {name}({args}):\n"
            f"  ours:     {res1['content'][0]['text']!r}\n"
            f"  official: {res2['content'][0]['text']!r}"
        )
    else:
        assert res1["structuredContent"] == res2["structuredContent"], (res1, res2)
        assert res1["content"][0]["text"] == res2["content"][0]["text"], (res1, res2)


def compare_validation_error(ours: McpClient, official: McpClient, name: str, args: dict) -> None:
    """Pydantic validation error wording may differ; both must return isError: true."""
    res1 = ours.call("tools/call", {"name": name, "arguments": args})["result"]
    res2 = official.call("tools/call", {"name": name, "arguments": args})["result"]
    assert res1.get("isError") is True, f"Ours should reject {name}({args}): {res1}"
    assert res2.get("isError") is True, f"Official should reject {name}({args}): {res2}"


def test_cli() -> int:
    checks = 0
    # --version
    r = subprocess.run([str(BLOODY_TOOLS_TIME_BIN), "--version"], capture_output=True, text=True, timeout=5)
    assert r.returncode == 0
    assert "bloody-tools-time 0.1.0 (compatible with mcp-server-time 2026.12.25)" in r.stdout
    assert r.stderr == ""
    checks += 1

    # Bad --local-timezone matches official error text and exits non-zero
    r_ours = subprocess.run(
        [str(BLOODY_TOOLS_TIME_BIN), "--local-timezone", "Mars/Olympus"],
        capture_output=True,
        text=True,
        timeout=5,
    )
    r_off = subprocess.run(
        [sys.executable, "-X", "utf8", "-m", "mcp_server_time", "--local-timezone", "Mars/Olympus"],
        capture_output=True,
        text=True,
        env={**os.environ, "PYTHONTZPATH": ""},
        timeout=10,
    )
    assert r_ours.returncode != 0 and r_off.returncode != 0
    assert r_ours.stderr.strip() == r_off.stderr.strip(), (r_ours.stderr, r_off.stderr)
    checks += 1

    # Bad --local-timezone with apostrophe (Python repr double-quotes)
    r_ours2 = subprocess.run(
        [str(BLOODY_TOOLS_TIME_BIN), "--local-timezone", "Bad'Zone"],
        capture_output=True,
        text=True,
        timeout=5,
    )
    r_off2 = subprocess.run(
        [sys.executable, "-X", "utf8", "-m", "mcp_server_time", "--local-timezone", "Bad'Zone"],
        capture_output=True,
        text=True,
        env={**os.environ, "PYTHONTZPATH": ""},
        timeout=10,
    )
    assert r_ours2.returncode != 0 and r_off2.returncode != 0
    assert r_ours2.stderr.strip() == r_off2.stderr.strip(), (r_ours2.stderr, r_off2.stderr)
    checks += 1

    # --transport streamable-http refused with clear line
    r_http = subprocess.run(
        [str(BLOODY_TOOLS_TIME_BIN), "--transport", "streamable-http"],
        capture_output=True,
        text=True,
        timeout=5,
    )
    assert r_http.returncode != 0
    assert "streamable-http" in r_http.stderr and "stdio" in r_http.stderr
    checks += 1

    # --transport=stdio accepted
    r_stdio = subprocess.run(
        [str(BLOODY_TOOLS_TIME_BIN), "--transport=stdio", "--local-timezone=UTC"],
        input="",
        capture_output=True,
        text=True,
        timeout=5,
    )
    assert r_stdio.returncode == 0 and r_stdio.stderr == ""
    checks += 1

    # Unknown option refused
    r_unk = subprocess.run(
        [str(BLOODY_TOOLS_TIME_BIN), "--no-such-flag"],
        capture_output=True,
        text=True,
        timeout=5,
    )
    assert r_unk.returncode != 0 and "Unknown option" in r_unk.stderr
    checks += 1

    return checks


def main() -> int:
    if not BLOODY_TOOLS_TIME_BIN.exists():
        print(f"FAIL: binary not found: {BLOODY_TOOLS_TIME_BIN}", file=sys.stderr)
        return 1

    total_checks = 0

    # 1. tools/list across three --local-timezone values
    for tz in ("UTC", "America/Denver", "Asia/Tokyo"):
        compare_tools_list(tz)
        total_checks += 1

    # 2. Full tool parity against live official server (using America/Denver as local default)
    ours, official = start_pair("America/Denver")
    try:
        # get_current_time (defaults + explicit + negative-DST zones)
        for args in (
            {},
            {"timezone": "UTC"},
            {"timezone": "America/New_York"},
            {"timezone": "Asia/Tokyo"},
            {"timezone": "Europe/Dublin"},
            {"timezone": "Africa/Casablanca"},
            {"timezone": "Africa/Windhoek"},
        ):
            compare_now_call(ours, official, "get_current_time", args)
            total_checks += 1

        # get_time_ago (defaults, valid spans, -0, cross-DST, huge overflow)
        for args in (
            {},
            {"timezone": "UTC"},
            {"days_ago": 0, "hours_ago": 0, "minutes_ago": 0, "seconds_ago": 0},
            {"days_ago": 1, "hours_ago": 2, "minutes_ago": 3, "seconds_ago": 4},
            {"timezone": "America/New_York", "days_ago": 180, "hours_ago": 5},
            {"timezone": "Europe/Dublin", "days_ago": 180},
            {"timezone": "Asia/Kathmandu", "hours_ago": 72, "minutes_ago": 15},
        ):
            compare_now_call(ours, official, "get_time_ago", args)
            total_checks += 1

        # Exact server.py errors & deterministic convert_time / get_time_ago calls
        exact_cases = [
            # Unknown tool -> JSON-RPC -32602
            ("no_such_tool", {}),
            # Empty timezone -> Missing required argument
            ("get_current_time", {"timezone": ""}),
            ("get_time_ago", {"timezone": ""}),
            ("convert_time", {"source_timezone": "", "time": "12:00", "target_timezone": "UTC"}),
            ("convert_time", {"source_timezone": "UTC", "time": "12:00", "target_timezone": ""}),
            # Check order: bad source + empty target must report missing target first (matching server.py)
            ("convert_time", {"source_timezone": "No/Such_Zone", "time": "12:00", "target_timezone": ""}),
            # Bad timezone (case sensitivity, directory name, quotes, escapes)
            ("get_current_time", {"timezone": "europe/warsaw"}),
            ("get_current_time", {"timezone": "America"}),
            ("get_current_time", {"timezone": "Foo'Bar"}),
            ("get_current_time", {"timezone": "Foo'Bar\"Baz"}),
            ("get_current_time", {"timezone": "Bad\\Zone\nLine"}),
            ("get_time_ago", {"timezone": "No/Such_Zone", "days_ago": 10**30}),
            # Huge span overflow
            ("get_time_ago", {"days_ago": 10**30}),
            ("get_time_ago", {"days_ago": 999999999}),
            ("get_time_ago", {"seconds_ago": 10**20}),
            # convert_time defaults (date omitted / date=null)
            ("convert_time", {"time": "12:00"}),
            ("convert_time", {"time": "12:00", "date": None}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05", "date": None}),
            ("convert_time", {"target_timezone": "Asia/Tokyo", "time": "09:05"}),
            # strptime forms and precision
            ("convert_time", {"source_timezone": "America/New_York", "time": "9:5", "target_timezone": "Asia/Tokyo", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "9:5:1", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05:01.5", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05:01.100000", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05:01.123456", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05:01.000000", "target_timezone": "UTC", "date": "2026-07-01"}),
            # LMT offsets with seconds
            ("convert_time", {"source_timezone": "Europe/London", "time": "12:00:00", "target_timezone": "America/New_York", "date": "1880-01-01"}),
            # Ambiguous & skipped times
            ("convert_time", {"source_timezone": "America/New_York", "time": "01:30", "target_timezone": "UTC", "date": "2026-11-01"}),
            ("convert_time", {"source_timezone": "America/New_York", "time": "02:30", "target_timezone": "UTC", "date": "2026-03-08"}),
            # Negative-DST & special zones
            ("convert_time", {"source_timezone": "Europe/Dublin", "time": "12:00", "target_timezone": "UTC", "date": "2026-01-15"}),
            ("convert_time", {"source_timezone": "Europe/Dublin", "time": "12:00", "target_timezone": "UTC", "date": "2026-07-15"}),
            ("convert_time", {"source_timezone": "Africa/Casablanca", "time": "12:00", "target_timezone": "UTC", "date": "2026-03-01"}),
            ("convert_time", {"source_timezone": "Africa/El_Aaiun", "time": "12:00", "target_timezone": "UTC", "date": "2026-03-01"}),
            ("convert_time", {"source_timezone": "Africa/Windhoek", "time": "12:00", "target_timezone": "UTC", "date": "2018-07-15"}),
            ("convert_time", {"source_timezone": "Europe/Vilnius", "time": "12:00", "target_timezone": "UTC", "date": "1998-07-15"}),
            ("convert_time", {"source_timezone": "Asia/Pyongyang", "time": "12:00", "target_timezone": "UTC", "date": "2018-06-15"}),
            # Bad time & bad date formats
            ("convert_time", {"source_timezone": "UTC", "time": " 09:05 ", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "25:00", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05:01.", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05:01.1234567", "target_timezone": "UTC", "date": "2026-07-01"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05", "target_timezone": "UTC", "date": "20260701"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05", "target_timezone": "UTC", "date": "2026-02-29"}),
            ("convert_time", {"source_timezone": "UTC", "time": "09:05", "target_timezone": "UTC", "date": "bad'date"}),
            # Year 1 / 9999 out-of-range
            ("convert_time", {"source_timezone": "Asia/Tokyo", "time": "00:30", "target_timezone": "UTC", "date": "0001-01-01"}),
            ("convert_time", {"source_timezone": "America/New_York", "time": "23:30", "target_timezone": "UTC", "date": "9999-12-31"}),
        ]
        for name, args in exact_cases:
            compare_exact_call(ours, official, name, args)
            total_checks += 1

        # Validation errors (strict ints, missing required fields, wrong field types)
        validation_cases = [
            ("get_time_ago", {"days_ago": 3.0}),
            ("get_time_ago", {"days_ago": 1e2}),
            ("get_time_ago", {"days_ago": True}),
            ("get_time_ago", {"days_ago": False}),
            ("get_time_ago", {"days_ago": "3"}),
            ("get_time_ago", {"days_ago": -1}),
            ("get_time_ago", {"hours_ago": 1.5}),
            ("get_time_ago", {"minutes_ago": -5}),
            ("get_time_ago", {"seconds_ago": None}),
            ("get_current_time", {"timezone": 123}),
            ("get_current_time", {"timezone": None}),
            ("convert_time", {}),
            ("convert_time", {"time": 1200}),
            ("convert_time", {"time": "12:00", "date": 20260701}),
            ("convert_time", {"source_timezone": None, "time": "12:00"}),
        ]
        for name, args in validation_cases:
            compare_validation_error(ours, official, name, args)
            total_checks += 1

        # Omitted arguments object on tools with all-optional params, plus extra ignored keys
        for tool_name in ("get_current_time", "get_time_ago"):
            for _ in range(5):
                r1 = ours.call("tools/call", {"name": tool_name})["result"]
                r2 = official.call("tools/call", {"name": tool_name})["result"]
                if r1["structuredContent"] == r2["structuredContent"]:
                    assert r1["content"][0]["text"] == r2["content"][0]["text"]
                    break
            else:
                raise AssertionError(f"Omitted arguments mismatch for {tool_name}: {r1} vs {r2}")
            total_checks += 1

        compare_exact_call(
            ours,
            official,
            "convert_time",
            {"time": "12:00", "date": "2026-07-01", "extra_ignored": 42},
        )
        total_checks += 1
    finally:
        rc1, err1 = ours.close()
        rc2, _ = official.close()
        assert rc1 == 0 and rc2 == 0, f"Unexpected exit codes: ours={rc1}, off={rc2}"
        assert err1 == "", f"Expected empty stderr on healthy piped run, got {err1!r}"

    # 3. CLI option checks
    total_checks += test_cli()

    print(f"PROTOCOL PARITY: {total_checks}/{total_checks} checks passed against mcp-server-time 2026.12.25")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
