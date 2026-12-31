#!/usr/bin/env python3
"""Generate tools/time/tzdata_gen.blood from pinned PyPI tzdata and tzlocal packages.

Run with PYTHONTZPATH="" inside a Python environment containing tzdata 2026.6
(IANA 2026f) and tzlocal 5.4.5:

    PYTHONTZPATH="" python -X utf8 tools/time/gen_tzdata.py

Pass --allow-refresh when intentionally updating to a newer tzdata/tzlocal release.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.metadata
import importlib.resources
import os
import pathlib
import re
import struct
import sys
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo, available_timezones, reset_tzpath

import tzdata
from tzlocal import windows_tz

PINNED_TZDATA_PKG = "2026.6"
PINNED_IANA_VERSION = "2026f"
PINNED_TZDATA_SHA256 = "79907252c571408dec92ae638a3a822f696ab561fd3db29dc1328c3453bea616"

PINNED_TZLOCAL_PKG = "5.4.5"
PINNED_WINTZ_SHA256 = "212b71da9cae598a8cb129997c44ccfa9438bb1c1072a4aff2a5c75b6013e67b"

EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
YEAR1_PROBE_SEC = int((datetime(1, 1, 3, tzinfo=timezone.utc) - EPOCH).total_seconds())

TZ_NAME_RE = r"(?:<[^>]+>|[A-Za-z]+)"
OFF_RE = r"[+-]?\d+(?::\d+(?::\d+)?)?"
RULE_RE = r"M(\d+)\.(\d+)\.(\d+)(?:/([+-]?\d+(?::\d+(?::\d+)?)?))?"
FOOTER_FIXED_RE = re.compile(rf"^{TZ_NAME_RE}({OFF_RE})$")
FOOTER_DST_RE = re.compile(rf"^{TZ_NAME_RE}({OFF_RE}){TZ_NAME_RE}({OFF_RE})?,{RULE_RE},{RULE_RE}$")


def utc_dt(sec: int) -> datetime:
    return EPOCH + timedelta(seconds=sec)


def parse_hms(s: str) -> int:
    neg = False
    if s.startswith("-"):
        neg = True
        s = s[1:]
    elif s.startswith("+"):
        s = s[1:]
    parts = [int(p) for p in s.split(":")]
    sec = (
        parts[0] * 3600
        + (parts[1] * 60 if len(parts) > 1 else 0)
        + (parts[2] if len(parts) > 2 else 0)
    )
    return -sec if neg else sec


def parse_tzif_v2(data: bytes) -> tuple[list[int], str]:
    if len(data) < 44 or data[:4] != b"TZif" or data[4:5] not in (b"2", b"3", b"4"):
        raise ValueError("Unsupported TZif header (expected version 2, 3, or 4)")
    isut, isstd, leap, timecnt, typecnt, charcnt = struct.unpack(">6I", data[20:44])
    off = 44 + timecnt * 4 + timecnt + typecnt * 6 + charcnt + leap * 8 + isstd + isut
    if data[off : off + 4] != b"TZif":
        raise ValueError("Missing TZif v2 second header")
    isut2, isstd2, leap2, timecnt2, typecnt2, charcnt2 = struct.unpack(
        ">6I", data[off + 20 : off + 44]
    )
    pos = off + 44
    trans = list(struct.unpack(f">{timecnt2}q", data[pos : pos + timecnt2 * 8]))
    pos += timecnt2 * 8
    pos += timecnt2  # type indices
    pos += typecnt2 * 6  # ttinfo
    pos += charcnt2 + leap2 * 12 + isstd2 + isut2
    footer = data[pos:].decode("ascii").strip()
    if not footer:
        raise ValueError("Empty TZif v2 POSIX footer")
    return trans, footer


def parse_footer(footer: str) -> tuple[int, int, int, int, int, int, int, int, int, int, int, int]:
    """Return (std_off, dst_off, dst_save, st_sec, et_sec, has_dst, sm, sw, sd, em, ew, ed)."""
    m = FOOTER_FIXED_RE.match(footer)
    if m:
        std_off = -parse_hms(m.group(1))
        return (std_off, std_off, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    m = FOOTER_DST_RE.match(footer)
    if not m:
        raise ValueError(f"Unsupported POSIX TZ footer format: {footer!r}")
    std_off = -parse_hms(m.group(1))
    dst_off = -parse_hms(m.group(2)) if m.group(2) is not None else std_off + 3600
    dst_save = dst_off - std_off
    sm, sw, sd = int(m.group(3)), int(m.group(4)), int(m.group(5))
    st_sec = parse_hms(m.group(6)) if m.group(6) is not None else 7200
    em, ew, ed = int(m.group(7)), int(m.group(8)), int(m.group(9))
    et_sec = parse_hms(m.group(10)) if m.group(10) is not None else 7200
    return (std_off, dst_off, dst_save, st_sec, et_sec, 1, sm, sw, sd, em, ew, ed)


def blood_str_literal(s: str) -> str:
    out = ['"']
    for ch in s:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "$":
            out.append("\\$")
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        else:
            out.append(ch)
    out.append('"')
    return "".join(out)


def blood_bytes_literal(raw: bytes) -> str:
    # Emit a single b"..." byte-string literal so Blood stores it directly in .rodata
    # without creating per-byte AST nodes or heap copies at startup.
    parts = ['b"']
    for b in raw:
        parts.append(f"\\x{b:02x}")
    parts.append('"')
    return "".join(parts)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parent / "tzdata_gen.blood",
        help="Output .blood file path",
    )
    parser.add_argument(
        "--allow-refresh",
        action="store_true",
        help="Allow tzdata/tzlocal versions and hashes other than the pinned ones",
    )
    args = parser.parse_args()

    if os.environ.get("PYTHONTZPATH"):
        print(
            "Error: PYTHONTZPATH must be empty or unset so zoneinfo reads only the tzdata package.",
            file=sys.stderr,
        )
        return 1
    # Force Python's zoneinfo to ignore any system /usr/share/zoneinfo (POSIX default).
    reset_tzpath(to=())

    tzdata_pkg_ver = importlib.metadata.version("tzdata")
    iana_ver = str(tzdata.IANA_VERSION)
    tzlocal_pkg_ver = importlib.metadata.version("tzlocal")

    names = sorted(available_timezones())
    if not names:
        print("Error: available_timezones() is empty.", file=sys.stderr)
        return 1

    # Read raw TZif bytes straight from tzdata and hash them deterministically.
    h_tz = hashlib.sha256()
    blob_to_rep: dict[bytes, str] = {}
    name_to_blob: dict[str, bytes] = {}
    for name in names:
        parts = name.split("/")
        pkg = "tzdata.zoneinfo" + ("." + ".".join(parts[:-1]) if len(parts) > 1 else "")
        raw = importlib.resources.files(pkg).joinpath(parts[-1]).read_bytes()
        h_tz.update(name.encode("utf-8") + b"\0" + struct.pack("<I", len(raw)) + raw)
        name_to_blob[name] = raw
        if raw not in blob_to_rep:
            blob_to_rep[raw] = name
    tzdata_sha256 = h_tz.hexdigest()

    win_tz_map = dict(windows_tz.win_tz)
    win_keys = sorted(win_tz_map.keys())
    h_win = hashlib.sha256()
    name_set = set(names)
    for k in win_keys:
        v = win_tz_map[k]
        if v not in name_set:
            raise ValueError(f"tzlocal win_tz target {v!r} for {k!r} not in available_timezones()")
        h_win.update(k.encode("utf-8") + b"\0" + v.encode("utf-8") + b"\n")
    wintz_sha256 = h_win.hexdigest()

    if not args.allow_refresh:
        if (
            tzdata_pkg_ver != PINNED_TZDATA_PKG
            or iana_ver != PINNED_IANA_VERSION
            or tzdata_sha256 != PINNED_TZDATA_SHA256
        ):
            print(
                f"Error: tzdata mismatch.\n"
                f"  expected: pkg={PINNED_TZDATA_PKG} iana={PINNED_IANA_VERSION} sha256={PINNED_TZDATA_SHA256}\n"
                f"  got:      pkg={tzdata_pkg_ver} iana={iana_ver} sha256={tzdata_sha256}\n"
                f"Pass --allow-refresh if intentionally refreshing tzdata.",
                file=sys.stderr,
            )
            return 1
        if tzlocal_pkg_ver != PINNED_TZLOCAL_PKG or wintz_sha256 != PINNED_WINTZ_SHA256:
            print(
                f"Error: tzlocal mismatch.\n"
                f"  expected: pkg={PINNED_TZLOCAL_PKG} sha256={PINNED_WINTZ_SHA256}\n"
                f"  got:      pkg={tzlocal_pkg_ver} sha256={wintz_sha256}\n"
                f"Pass --allow-refresh if intentionally refreshing tzlocal.",
                file=sys.stderr,
            )
            return 1

    # Order unique zones deterministically by their lexicographically smallest name.
    unique_blobs = sorted(blob_to_rep.items(), key=lambda kv: kv[1])
    blob_to_zone_id = {blob: idx for idx, (blob, _rep) in enumerate(unique_blobs)}
    zone_ids = [blob_to_zone_id[name_to_blob[name]] for name in names]

    # Ask Python's own ZoneInfo for every (utcoffset, dst) pair so Blood never guesses dst().
    zone_records: list[tuple[list[tuple[int, tuple[int, int]]], tuple[int, int], tuple[int, ...]]] = []
    period_type_set: set[tuple[int, int]] = set()
    footer_rule_set: set[tuple[int, ...]] = set()

    for raw, rep in unique_blobs:
        trans, footer = parse_tzif_v2(raw)
        rule = parse_footer(footer)
        footer_rule_set.add(rule)
        zi = ZoneInfo(rep)

        if trans:
            # Verify initial period is constant from year 1 up to trans[0] - 1.
            dt_init_a = utc_dt(YEAR1_PROBE_SEC).astimezone(zi)
            dt_init_b = utc_dt(trans[0] - 1).astimezone(zi)
            init_pair = (
                int(dt_init_a.utcoffset().total_seconds()),
                int(dt_init_a.dst().total_seconds()),
            )
            init_pair_b = (
                int(dt_init_b.utcoffset().total_seconds()),
                int(dt_init_b.dst().total_seconds()),
            )
            if init_pair != init_pair_b:
                raise ValueError(f"Non-constant initial period in {rep}: {init_pair} vs {init_pair_b}")
            period_type_set.add(init_pair)

            t_list: list[tuple[int, tuple[int, int]]] = []
            for t in trans:
                dt = utc_dt(t).astimezone(zi)
                pair = (int(dt.utcoffset().total_seconds()), int(dt.dst().total_seconds()))
                period_type_set.add(pair)
                t_list.append((t, pair))
        else:
            dt_init = utc_dt(0).astimezone(zi)
            init_pair = (
                int(dt_init.utcoffset().total_seconds()),
                int(dt_init.dst().total_seconds()),
            )
            period_type_set.add(init_pair)
            t_list = []

        zone_records.append((t_list, init_pair, rule))

    period_types = sorted(period_type_set)
    period_type_id = {pair: idx for idx, pair in enumerate(period_types)}
    footer_rules = sorted(footer_rule_set)
    footer_rule_id = {rule: idx for idx, rule in enumerate(footer_rules)}

    if len(period_types) > 65535 or len(footer_rules) > 65535 or len(unique_blobs) > 65535:
        raise ValueError("Table index exceeded u16 limit")

    # Pack binary tables (all little-endian).
    zone_meta_buf = bytearray()
    trans_buf = bytearray()
    trans_cursor = 0
    for t_list, init_pair, rule in zone_records:
        if len(t_list) > 65535:
            raise ValueError("Zone transition count exceeded u16 limit")
        zone_meta_buf.extend(
            struct.pack(
                "<IHHH",
                trans_cursor,
                len(t_list),
                period_type_id[init_pair],
                footer_rule_id[rule],
            )
        )
        for t_sec, pair in t_list:
            trans_buf.extend(struct.pack("<qH", t_sec, period_type_id[pair]))
        trans_cursor += len(t_list)

    period_types_buf = bytearray()
    for off_sec, dst_sec in period_types:
        period_types_buf.extend(struct.pack("<ii", off_sec, dst_sec))

    footer_rules_buf = bytearray()
    for rule in footer_rules:
        std_off, dst_off, dst_save, st_sec, et_sec, has_dst, sm, sw, sd, em, ew, ed = rule
        footer_rules_buf.extend(
            struct.pack(
                "<iiiiiBBBBBBBB",
                std_off,
                dst_off,
                dst_save,
                st_sec,
                et_sec,
                has_dst,
                sm,
                sw,
                sd,
                em,
                ew,
                ed,
                0,
            )
        )

    assert len(zone_meta_buf) == len(unique_blobs) * 10
    assert len(period_types_buf) == len(period_types) * 8
    assert len(trans_buf) == trans_cursor * 10
    assert len(footer_rules_buf) == len(footer_rules) * 28

    lines: list[str] = []
    lines.append("// AUTO-GENERATED by tools/time/gen_tzdata.py. Do not edit by hand.")
    lines.append(
        f"// Sources: PyPI tzdata {tzdata_pkg_ver} (IANA {iana_ver}, sha256 {tzdata_sha256})"
    )
    lines.append(
        f"//          PyPI tzlocal {tzlocal_pkg_ver} windows_tz.win_tz (sha256 {wintz_sha256})"
    )
    lines.append("namespace bloody_tools_time")
    lines.append("")
    lines.append(f'pub const TZDATA_PKG_VERSION: str = {blood_str_literal(tzdata_pkg_ver)}')
    lines.append(f'pub const TZDATA_IANA_VERSION: str = {blood_str_literal(iana_ver)}')
    lines.append(f'pub const TZLOCAL_PKG_VERSION: str = {blood_str_literal(tzlocal_pkg_ver)}')
    lines.append("")
    lines.append(f"pub const TZ_COUNT: u64 = {len(names)}u64")
    lines.append(f"pub const UNIQUE_ZONE_COUNT: u64 = {len(unique_blobs)}u64")
    lines.append(f"pub const PERIOD_TYPE_COUNT: u64 = {len(period_types)}u64")
    lines.append(f"pub const TRANS_COUNT: u64 = {trans_cursor}u64")
    lines.append(f"pub const FOOTER_RULE_COUNT: u64 = {len(footer_rules)}u64")
    lines.append(f"pub const WIN_TZ_COUNT: u64 = {len(win_keys)}u64")
    lines.append("")

    # Sorted IANA timezone names
    lines.append(f"pub const TZ_NAMES: [str; {len(names)}] = [")
    for name in names:
        lines.append(f"    {blood_str_literal(name)},")
    lines.append("]")
    lines.append("")

    # Mapping from TZ_NAMES index -> unique zone index (0..UNIQUE_ZONE_COUNT-1)
    lines.append(f"pub const TZ_ZONE_IDS: [u16; {len(zone_ids)}] = [")
    for i in range(0, len(zone_ids), 16):
        chunk = ", ".join(f"{z}u16" for z in zone_ids[i : i + 16])
        lines.append(f"    {chunk},")
    lines.append("]")
    lines.append("")

    # Packed read-only binary tables (.rodata, zero heap copy at startup)
    # ZONE_META record (10 bytes LE): trans_start: u32, trans_count: u16, init_type_id: u16, footer_rule_id: u16
    lines.append(
        f"pub const ZONE_META: [u8; {len(zone_meta_buf)}] = {blood_bytes_literal(bytes(zone_meta_buf))}"
    )
    lines.append("")

    # PERIOD_TYPES record (8 bytes LE): utcoffset_sec: i32, dst_sec: i32
    lines.append(
        f"pub const PERIOD_TYPES: [u8; {len(period_types_buf)}] = {blood_bytes_literal(bytes(period_types_buf))}"
    )
    lines.append("")

    # TRANS_BLOB record (10 bytes LE): start_utc_sec: i64, type_id: u16
    lines.append(
        f"pub const TRANS_BLOB: [u8; {len(trans_buf)}] = {blood_bytes_literal(bytes(trans_buf))}"
    )
    lines.append("")

    # FOOTER_RULES record (28 bytes LE):
    #   std_off: i32, dst_off: i32, dst_save: i32, st_sec: i32, et_sec: i32,
    #   has_dst: u8, sm: u8, sw: u8, sd: u8, em: u8, ew: u8, ed: u8, pad: u8
    lines.append(
        f"pub const FOOTER_RULES: [u8; {len(footer_rules_buf)}] = {blood_bytes_literal(bytes(footer_rules_buf))}"
    )
    lines.append("")

    # Sorted Windows TimeZoneKeyName -> IANA name table (from tzlocal)
    lines.append(f"pub const WIN_TZ_NAMES: [str; {len(win_keys)}] = [")
    for k in win_keys:
        lines.append(f"    {blood_str_literal(k)},")
    lines.append("]")
    lines.append("")

    lines.append(f"pub const WIN_TZ_IANA: [str; {len(win_keys)}] = [")
    for k in win_keys:
        lines.append(f"    {blood_str_literal(win_tz_map[k])},")
    lines.append("]")
    lines.append("")

    content = "\n".join(lines)
    args.output.write_text(content, encoding="utf-8", newline="\n")
    out_sha = hashlib.sha256(content.encode("utf-8")).hexdigest()
    print(
        f"Generated {args.output.name}: IANA={iana_ver} (tzdata {tzdata_pkg_ver}), "
        f"tzlocal={tzlocal_pkg_ver}, zones={len(names)} ({len(unique_blobs)} unique), "
        f"transitions={trans_cursor}, periods={len(period_types)}, footers={len(footer_rules)}, "
        f"win_tz={len(win_keys)}, bytes={len(content.encode('utf-8'))}, sha256={out_sha}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
