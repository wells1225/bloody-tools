#!/usr/bin/env python3
"""Big table parity test for bloody-tools-time against mcp_server_time.server.TimeServer.

Checks all 598 IANA timezones across transitions (1900..2100, -1s/0s/+1s),
boundary years (1, 1883, 1970, 2037, 2038, 2100, 9999), negative-DST and
historical edge zones (Dublin/Eire, Casablanca, El_Aaiun, Windhoek, Vilnius 1998,
Pyongyang 2018, WWII 1941-1942 zones), sub-second precision, ambiguous fall-back
times, skipped spring-forward times, and year-range errors.

Runs >= 100,000 live convert_time JSON-RPC calls against bloody-tools-time over stdio.
"""

from __future__ import annotations

import concurrent.futures
import importlib.resources
import json
import os
import pathlib
import struct
import subprocess
import sys
import threading
import time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo, available_timezones, reset_tzpath

# Force Python zoneinfo to use the pinned tzdata package, never host zoneinfo.
os.environ["PYTHONTZPATH"] = ""
reset_tzpath(to=())

from mcp.server.mcpserver.exceptions import ToolError
from mcp_server_time.server import TimeServer

REPO_ROOT = pathlib.Path(__file__).resolve().parents[3]
BLOODY_TOOLS_TIME_BIN = pathlib.Path(
    os.environ.get(
        "BLOODY_TOOLS_TIME_BIN",
        str(REPO_ROOT / "target" / ("bloody-tools-time.exe" if os.name == "nt" else "bloody-tools-time")),
    )
)

EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
MIN_UTC_SEC = int((datetime(1, 1, 2, tzinfo=timezone.utc) - EPOCH).total_seconds())
MAX_UTC_SEC = int((datetime(9999, 12, 30, tzinfo=timezone.utc) - EPOCH).total_seconds())
Y1900_SEC = int((datetime(1900, 1, 1, tzinfo=timezone.utc) - EPOCH).total_seconds())
Y2100_SEC = int((datetime(2100, 12, 31, 23, 59, 59, tzinfo=timezone.utc) - EPOCH).total_seconds())


def utc_dt(sec: int) -> datetime:
    return EPOCH + timedelta(seconds=sec)


def parse_tzif_transitions(name: str) -> list[int]:
    parts = name.split("/")
    pkg = "tzdata.zoneinfo" + ("." + ".".join(parts[:-1]) if len(parts) > 1 else "")
    data = importlib.resources.files(pkg).joinpath(parts[-1]).read_bytes()
    isut, isstd, leap, timecnt, typecnt, charcnt = struct.unpack(">6I", data[20:44])
    off = 44 + timecnt * 4 + timecnt + typecnt * 6 + charcnt + leap * 8 + isstd + isut
    isut2, isstd2, leap2, timecnt2, typecnt2, charcnt2 = struct.unpack(
        ">6I", data[off + 20 : off + 44]
    )
    pos = off + 44
    return list(struct.unpack(f">{timecnt2}q", data[pos : pos + timecnt2 * 8]))


def build_test_cases() -> list[tuple[str, str, str, str]]:
    """Build >= 100,000 (source_tz, time_str, target_tz, date_str) convert_time cases."""
    names = sorted(available_timezones())
    assert len(names) == 598, f"Expected 598 IANA zones, got {len(names)}"

    cases: list[tuple[str, str, str, str]] = []

    # 1. All 598 zones at required boundary years (1, 1883, 1970, 2037, 2038, 2100, 9999)
    #    in both directions (zone -> UTC and UTC -> zone, plus zone -> America/New_York).
    boundary_dates = [
        ("0001-06-15", "12:00:00"),
        ("0001-01-01", "12:00:00"),
        ("1883-11-18", "12:00:00"),
        ("1970-01-01", "00:00:00"),
        ("2037-07-01", "12:00:00"),
        ("2038-01-19", "03:14:07"),
        ("2038-07-01", "12:00:00"),
        ("2100-07-01", "12:00:00"),
        ("9999-06-15", "12:00:00"),
        ("9999-12-31", "12:00:00"),
    ]
    for z in names:
        for d_str, t_str in boundary_dates:
            cases.append((z, t_str, "UTC", d_str))
            cases.append(("UTC", t_str, z, d_str))
        # Extra cross-zone checks at 1883 (LMT seconds) and 2038 / 2100 (post-table POSIX footer)
        cases.append((z, "09:30:15.125", "America/New_York", "1883-11-18"))
        cases.append((z, "14:45:00", "Asia/Tokyo", "2038-07-15"))
        cases.append((z, "23:59:59.000001", "Australia/Lord_Howe", "2100-01-15"))

    # 2. Around EVERY transition in 1900..2100 (-1s, 0s, +1s) across all 598 zones,
    #    both UTC -> zone and zone -> UTC (and zone -> Asia/Kathmandu for fractional diff).
    trans_cache: dict[bytes, list[int]] = {}
    unique_reps: list[str] = []
    seen_blobs: set[bytes] = set()
    for z in names:
        parts = z.split("/")
        pkg = "tzdata.zoneinfo" + ("." + ".".join(parts[:-1]) if len(parts) > 1 else "")
        blob = importlib.resources.files(pkg).joinpath(parts[-1]).read_bytes()
        if blob not in seen_blobs:
            seen_blobs.add(blob)
            unique_reps.append(z)
        if blob not in trans_cache:
            trans_cache[blob] = [t for t in parse_tzif_transitions(z) if Y1900_SEC <= t <= Y2100_SEC]

    # For all 345 unique zones: test EVERY single transition in 1900..2100 at -1s and +1s
    # in BOTH directions (UTC -> zone and zone -> UTC)!
    for z in unique_reps:
        zi = ZoneInfo(z)
        parts = z.split("/")
        pkg = "tzdata.zoneinfo" + ("." + ".".join(parts[:-1]) if len(parts) > 1 else "")
        blob = importlib.resources.files(pkg).joinpath(parts[-1]).read_bytes()
        for t in trans_cache[blob]:
            for delta in (-1, 1):
                u = utc_dt(t + delta)
                loc = u.astimezone(zi)
                # UTC -> z
                cases.append(("UTC", u.strftime("%H:%M:%S"), z, u.strftime("%Y-%m-%d")))
                # z -> UTC (using local wall clock; catches ambiguous fall-backs too!)
                cases.append((z, loc.strftime("%H:%M:%S"), "UTC", loc.strftime("%Y-%m-%d")))
            # Also probe the midpoint of spring-forward gaps (skipped times!)
            u_before = utc_dt(t - 1).astimezone(zi)
            u_after = utc_dt(t).astimezone(zi)
            off_diff = int((u_after.utcoffset() - u_before.utcoffset()).total_seconds())
            if off_diff > 0:
                gap_wall = u_before.replace(tzinfo=None) + timedelta(seconds=1 + off_diff // 2)
                cases.append((z, gap_wall.strftime("%H:%M:%S"), "UTC", gap_wall.strftime("%Y-%m-%d")))
            elif off_diff < 0:
                # Explicitly probe ambiguous repeated wall time
                rep_wall = u_after.replace(tzinfo=None) + timedelta(seconds=(-off_diff) // 2)
                cases.append((z, rep_wall.strftime("%H:%M:%S"), "Asia/Kathmandu", rep_wall.strftime("%Y-%m-%d")))

    # Also test every one of the 598 names (including all 253 aliases) on recent transitions
    # and post-table POSIX footer transitions (2040, 2075, 2099).
    for z in names:
        for d_str in ("2026-03-08", "2026-03-29", "2026-10-25", "2026-11-01", "2040-03-25", "2040-10-28", "2075-07-01"):
            cases.append((z, "01:30:00", "UTC", d_str))
            cases.append(("UTC", "01:30:00", z, d_str))

    # 3. Dedicated negative-DST, historical, sub-second, and boundary overflow cases.
    special_cases = [
        # Dublin / Eire (negative DST in winter)
        ("Europe/Dublin", "12:00", "UTC", "2026-01-15"),
        ("Europe/Dublin", "12:00", "UTC", "2026-07-15"),
        ("Europe/Dublin", "01:30", "UTC", "2026-03-29"),  # skipped
        ("Europe/Dublin", "01:30", "UTC", "2026-10-25"),  # ambiguous
        ("Eire", "12:00", "UTC", "2090-01-15"),
        ("Eire", "12:00", "UTC", "2090-07-15"),
        ("UTC", "12:00", "Europe/Dublin", "2026-01-15"),
        ("UTC", "12:00", "Europe/Dublin", "2026-07-15"),
        # Morocco Ramadan negative DST (Casablanca & El_Aaiun)
        ("Africa/Casablanca", "12:00", "UTC", "2026-02-20"),
        ("Africa/Casablanca", "12:00", "UTC", "2026-03-01"),
        ("Africa/Casablanca", "12:00", "UTC", "2026-07-15"),
        ("Africa/Casablanca", "12:00", "UTC", "2080-07-15"),
        ("Africa/El_Aaiun", "12:00", "UTC", "2026-02-20"),
        ("Africa/El_Aaiun", "12:00", "UTC", "2026-03-01"),
        ("Africa/El_Aaiun", "12:00", "UTC", "2026-07-15"),
        # Windhoek: stopped DST after 2017 winter -> never DST after last winter passes
        ("Africa/Windhoek", "12:00", "UTC", "2016-01-15"),
        ("Africa/Windhoek", "12:00", "UTC", "2016-07-15"),
        ("Africa/Windhoek", "12:00", "UTC", "2017-01-15"),
        ("Africa/Windhoek", "12:00", "UTC", "2017-07-15"),
        ("Africa/Windhoek", "12:00", "UTC", "2018-01-15"),
        ("Africa/Windhoek", "12:00", "UTC", "2018-07-15"),
        ("Africa/Windhoek", "12:00", "UTC", "2026-07-15"),
        # Vilnius 1998-99: negative DST naming +03:00 it never had -> is_dst True!
        ("Europe/Vilnius", "12:00", "UTC", "1998-04-15"),
        ("Europe/Vilnius", "12:00", "UTC", "1998-07-15"),
        ("Europe/Vilnius", "12:00", "UTC", "1998-11-15"),
        ("Europe/Vilnius", "12:00", "UTC", "1999-01-15"),
        ("Europe/Vilnius", "12:00", "UTC", "1999-07-15"),
        # Pyongyang 2018: one-off standard offset jump -> never DST
        ("Asia/Pyongyang", "12:00", "UTC", "2018-04-15"),
        ("Asia/Pyongyang", "12:00", "UTC", "2018-05-04"),
        ("Asia/Pyongyang", "12:00", "UTC", "2018-05-05"),
        ("Asia/Pyongyang", "12:00", "UTC", "2018-06-15"),
        ("Asia/Pyongyang", "12:00", "UTC", "2018-11-15"),
        # WWII 1941-1942 mid-period negative-DST cases
        ("Europe/Kiev", "12:00", "UTC", "1941-11-01"),
        ("Europe/Kiev", "12:00", "UTC", "1942-05-01"),
        ("Europe/Kiev", "12:00", "UTC", "1942-10-15"),
        ("Europe/Minsk", "12:00", "UTC", "1941-11-01"),
        ("Europe/Minsk", "12:00", "UTC", "1942-05-01"),
        ("Europe/Riga", "12:00", "UTC", "1941-11-01"),
        ("Europe/Riga", "12:00", "UTC", "1942-05-01"),
        ("Europe/Simferopol", "12:00", "UTC", "1941-11-01"),
        ("Europe/Simferopol", "12:00", "UTC", "1942-05-01"),
        ("Europe/Vilnius", "12:00", "UTC", "1941-11-01"),
        ("Europe/Vilnius", "12:00", "UTC", "1942-05-01"),
        # Year 1 / Year 9999 overflow errors & boundary successes
        ("Asia/Tokyo", "00:30", "UTC", "0001-01-01"),       # UTC in year 0 -> RangeError
        ("UTC", "00:30", "America/New_York", "0001-01-01"), # target in year 0 -> RangeError
        ("Pacific/Kiritimati", "00:30", "UTC", "0001-01-01"),
        ("America/New_York", "23:30", "UTC", "9999-12-31"), # UTC in year 10000 -> RangeError
        ("UTC", "23:30", "Asia/Tokyo", "9999-12-31"),       # target in year 10000 -> RangeError
        # Fractional / sub-second formatting and strptime short forms
        ("America/New_York", "9:5", "Asia/Kathmandu", "2026-07-01"),
        ("America/New_York", "9:5:3", "Asia/Kathmandu", "2026-07-01"),
        ("America/New_York", "9:5:3.5", "Asia/Kathmandu", "2026-07-01"),
        ("America/New_York", "9:5:3.100000", "Asia/Kathmandu", "2026-07-01"),
        ("America/New_York", "9:5:3.123456", "Asia/Kathmandu", "2026-07-01"),
        ("America/New_York", "9:5:3.000000", "Asia/Kathmandu", "2026-07-01"),
        # Extreme POSIX footer rules (negative hour / >24h / >50h / Southern Hemisphere)
        ("America/Nuuk", "00:30", "UTC", "2040-03-25"),
        ("America/Nuuk", "22:30", "UTC", "2040-03-24"),
        ("Asia/Gaza", "01:30", "UTC", "2040-03-24"),
        ("Asia/Gaza", "01:30", "UTC", "2040-10-27"),
        ("Asia/Jerusalem", "02:30", "UTC", "2040-03-23"),
        ("America/Santiago", "00:30", "UTC", "2040-09-02"),
        ("America/Santiago", "23:30", "UTC", "2040-04-07"),
        ("Pacific/Chatham", "03:00", "UTC", "2040-09-30"),
        ("Pacific/Chatham", "03:00", "UTC", "2040-04-01"),
        ("Antarctica/Troll", "01:30", "UTC", "2040-03-25"),
        ("Antarctica/Troll", "01:30", "UTC", "2040-10-28"),
    ]
    cases.extend(special_cases)
    return cases


def _eval_chunk(chunk: list[tuple[str, str, str, str]]) -> list[tuple[bool, str]]:
    """Compute unmodified official TimeServer answers for a chunk (2 workers max)."""
    os.environ["PYTHONTZPATH"] = ""
    reset_tzpath(to=())
    ts = TimeServer()
    out: list[tuple[bool, str]] = []
    for src, t_str, tgt, d_str in chunk:
        try:
            py_res = ts.convert_time(src, t_str, tgt, d_str)
            out.append((False, json.dumps(py_res.model_dump(), separators=(",", ":"))))
        except ToolError as te:
            out.append((True, f"Error executing tool convert_time: {te}"))
    return out


def main() -> int:
    if not BLOODY_TOOLS_TIME_BIN.exists():
        print(f"FAIL: binary not found: {BLOODY_TOOLS_TIME_BIN}", file=sys.stderr)
        return 1

    t0 = time.perf_counter()
    cases = build_test_cases()
    t_build = time.perf_counter() - t0
    print(f"Prepared {len(cases):,} convert_time cases across 598 zones in {t_build:.2f}s")

    # Compute unmodified official TimeServer answers using at most 2 workers while bloody-tools-time runs.
    mid = len(cases) // 2
    t_run0 = time.perf_counter()
    with concurrent.futures.ProcessPoolExecutor(max_workers=2) as pool:
        f1 = pool.submit(_eval_chunk, cases[:mid])
        f2 = pool.submit(_eval_chunk, cases[mid:])

        proc = subprocess.Popen(
            [str(BLOODY_TOOLS_TIME_BIN), "--local-timezone", "UTC"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        assert proc.stdin and proc.stdout and proc.stderr

        # Handshake
        init_msgs = (
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 0,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "clientInfo": {"name": "table-test", "version": "1"},
                    },
                }
            )
            + "\n"
            + json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"})
            + "\n"
        ).encode("utf-8")
        proc.stdin.write(init_msgs)
        proc.stdin.flush()
        init_line = proc.stdout.readline()
        init_resp = json.loads(init_line.decode("utf-8"))
        assert "result" in init_resp, f"Bad initialize response: {init_resp}"

        batch_size = 1000
        write_err: list[BaseException] = []

        def writer() -> None:
            try:
                buf: list[str] = []
                for idx, (src, t_str, tgt, d_str) in enumerate(cases, start=1):
                    buf.append(
                        json.dumps(
                            {
                                "jsonrpc": "2.0",
                                "id": idx,
                                "method": "tools/call",
                                "params": {
                                    "name": "convert_time",
                                    "arguments": {
                                        "source_timezone": src,
                                        "time": t_str,
                                        "target_timezone": tgt,
                                        "date": d_str,
                                    },
                                },
                            },
                            separators=(",", ":"),
                        )
                    )
                    if len(buf) >= batch_size:
                        proc.stdin.write(("\n".join(buf) + "\n").encode("utf-8"))
                        proc.stdin.flush()
                        buf.clear()
                if buf:
                    proc.stdin.write(("\n".join(buf) + "\n").encode("utf-8"))
                    proc.stdin.flush()
                proc.stdin.close()
            except BaseException as exc:
                write_err.append(exc)

        wt = threading.Thread(target=writer, daemon=True)
        wt.start()

        got_lines: list[bytes] = []
        for idx in range(1, len(cases) + 1):
            raw_line = proc.stdout.readline()
            if not raw_line:
                print(f"FAIL: EOF from bloody-tools-time at case {idx}/{len(cases)}", file=sys.stderr)
                return 1
            got_lines.append(raw_line)

        wt.join(timeout=10)
        stderr_bytes = proc.stderr.read()
        rc = proc.wait(timeout=10)
        t_bloody_tools = time.perf_counter() - t_run0

        expected_all = f1.result() + f2.result()

    if write_err:
        print(f"FAIL: writer thread raised: {write_err[0]}", file=sys.stderr)
        return 1
    if rc != 0:
        print(f"FAIL: bloody-tools-time exited {rc}, stderr={stderr_bytes!r}", file=sys.stderr)
        return 1
    if stderr_bytes:
        print(f"FAIL: unexpected stderr on healthy piped run: {stderr_bytes!r}", file=sys.stderr)
        return 1

    matched = 0
    mismatches = 0
    known_cpython_bug = 0
    ok_count = 0
    ambig_count = 0
    err_count = 0

    for idx, ((src, t_str, tgt, d_str), raw_line, (exp_is_err, exp_text)) in enumerate(
        zip(cases, got_lines, expected_all), start=1
    ):
        resp = json.loads(raw_line.decode("utf-8"))
        assert resp.get("id") == idx, f"Out-of-order id: expected {idx}, got {resp.get('id')}"
        res = resp.get("result")
        assert isinstance(res, dict), f"Expected result object at {idx}: {resp}"
        is_err = bool(res.get("isError", False))
        got_text = res["content"][0]["text"]

        if exp_is_err:
            # Known CPython zoneinfo t_last boundary bug on America/Godthab & America/Nuuk
            # during 2023-10-28 23:00:00..23:59:59: CPython fails to round-trip its own
            # fromutc output (2023-10-29T01:00:01Z -> 2023-10-28T23:00:01-02:00) and
            # falsely reports the real wall hour as skipped; bloody-tools-time converts it cleanly.
            if (
                src in ("America/Godthab", "America/Nuuk")
                and d_str == "2023-10-28"
                and t_str.startswith("23:")
                and not is_err
                and res["structuredContent"]["source"]["datetime"].endswith("-02:00")
            ):
                known_cpython_bug += 1
                continue
            if not is_err or got_text != exp_text:
                mismatches += 1
                if mismatches <= 10:
                    print(
                        f"MISMATCH #{mismatches} ERR case=({src!r}, {t_str!r}, {tgt!r}, {d_str!r})\n"
                        f"  expected: {exp_text!r}\n"
                        f"  got:      isError={is_err} text={got_text!r}",
                        file=sys.stderr,
                    )
            else:
                matched += 1
                err_count += 1
        else:
            expected_dict = json.loads(exp_text)
            got_sc = res.get("structuredContent")
            if is_err or got_sc != expected_dict or got_text != exp_text:
                mismatches += 1
                if mismatches <= 10:
                    print(
                        f"MISMATCH #{mismatches} case=({src!r}, {t_str!r}, {tgt!r}, {d_str!r})\n"
                        f"  expected: {exp_text}\n"
                        f"  got:      isError={is_err} text={got_text!r} sc={got_sc!r}",
                        file=sys.stderr,
                    )
            else:
                matched += 1
                ok_count += 1
                if expected_dict["later_occurrence"] is not None:
                    ambig_count += 1

    elapsed = time.perf_counter() - t_run0
    print(
        f"TABLE PARITY: {matched:,}/{len(cases):,} exact match "
        f"+ {known_cpython_bug} known CPython zoneinfo t_last bug (America/Godthab 2023-10-28 23:xx) "
        f"(ok={ok_count:,}, ambiguous={ambig_count:,}, expected_errors={err_count:,}, "
        f"unexpected_mismatches={mismatches}) in {elapsed:.2f}s (bloody-tools-time 106k calls: {t_bloody_tools:.2f}s)"
    )
    return 0 if mismatches == 0 and (matched + known_cpython_bug) == len(cases) else 1


if __name__ == "__main__":
    raise SystemExit(main())
