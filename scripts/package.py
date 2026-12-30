"""Assemble a release from native builds, verified 0.4.0 inputs and locally built Blood tools."""

import argparse
import gzip
import hashlib
import io
from pathlib import Path
import sys
import tarfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
TARGETS = {
    "windows-x64": "x86_64-pc-windows-msvc",
    "linux-x86_64": "x86_64-unknown-linux-musl",
    "macos-arm64": "aarch64-apple-darwin",
}
TOOLS = ("bcsv", "btoml", "bsort", "bjq", "blood-browser")
OWN_TOOLS = (
    ("brisk-memory", "memory"),
    ("brisk-thinking", "thinking"),
    ("brisk-time", "time"),
    ("bfzf", "data"),
    ("brisk-yaml", "data"),
    ("brisk-markdown", "data"),
)
FORBIDDEN_TOOLS = ("brisk-memory-lock-test", "brisk-git")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def digest_bytes(data):
    return hashlib.sha256(data).hexdigest()


def read_archive(path):
    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as archive:
            return {m.filename: archive.read(m) for m in archive.infolist() if not m.is_dir()}
    with tarfile.open(path) as archive:
        return {m.name: archive.extractfile(m).read() for m in archive if m.isfile()}


def parse_checksums(path):
    entries = {}
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) < 2:
            raise ValueError(f"Malformed checksum line in {path}: {raw!r}")
        sha = parts[0].lower()
        name = parts[1].lstrip("*")
        if len(sha) != 64 or any(c not in "0123456789abcdef" for c in sha):
            raise ValueError(f"Invalid SHA-256 in {path}: {raw!r}")
        if name in entries:
            raise ValueError(f"Repeated checksum entry for {name} in {path}")
        entries[name] = sha
    return entries


def upstream(folder, suffix, ext):
    sums = parse_checksums(folder / "SHA256SUMS")
    files = {"THIRD-PARTY.txt": (ROOT / "THIRD-PARTY.txt").read_bytes()}
    for name in ("brisk-0.4.0", "blood-data-0.3.0", "blood-browser-0.1.12"):
        path = folder / f"{name}-{suffix}"
        if sums.get(path.name) != digest(path):
            raise ValueError(f"Missing, repeated or incorrect checksum for {path.name}")
        for entry, data in read_archive(path).items():
            if name == "brisk-0.4.0":
                if not entry.startswith("licenses/"):
                    continue
                dest = entry
            elif entry == "README.md":
                dest = f"blood/upstream/{name}-package.md"
            elif name.startswith("blood-browser") and entry != "blood-browser" + ext:
                dest = f"blood/upstream/blood-browser/{entry}"
            else:
                dest = f"blood/{entry}"
            if dest in files or entry.startswith("/") or ".." in entry.split("/") or "\\" in entry:
                raise ValueError(f"Unexpected archive member {entry}")
            files[dest] = data
    required = ["THIRD-PARTY.txt", "licenses/rust-std.html.gz"]
    for tool in TOOLS:
        required.append("blood/" + tool + ext)
        notice = "NOTICES.txt" if tool == "blood-browser" else "UNICODE-LICENSE.txt"
        required.extend(f"blood/upstream/{tool}/{doc}" for doc in ("LICENSE", notice))
    for member in required:
        if not files.get(member):
            raise ValueError(f"Missing {member} in {suffix}")
    return files


def own_tools(folder, system, ext, *, allow_flat=True):
    sums_path = folder / "SHA256SUMS"
    if not sums_path.is_file():
        raise ValueError(f"Missing checksum list: {sums_path}")
    sums = parse_checksums(sums_path)
    license_bytes = (ROOT / "LICENSE").read_bytes()
    files = {}
    for program, short in OWN_TOOLS:
        filename = program + ext
        rel_sys = f"{system}/{filename}"
        sys_path = folder / system / filename
        flat_path = folder / filename
        if sys_path.is_file():
            src = sys_path
            key = rel_sys if rel_sys in sums else filename
        elif flat_path.is_file():
            if not allow_flat:
                raise ValueError(
                    f"Refusing flat --own-tools layout for multiple systems; place {filename} under {folder / system}"
                )
            src = flat_path
            key = filename
        else:
            raise ValueError(f"Missing built program {filename} for {system} in {folder}")
        actual = digest(src)
        if sums.get(key) != actual:
            raise ValueError(f"Missing or incorrect checksum for {key} ({src})")
        data = src.read_bytes()
        if not data:
            raise ValueError(f"Empty program binary: {src}")
        files[f"blood/{filename}"] = data
        notices_dir = ROOT / "tools" / short
        files[f"blood/upstream/{program}/LICENSE"] = (
            (notices_dir / "LICENSE").read_bytes() if program == "bfzf" else license_bytes
        )
        notices_path = notices_dir / "NOTICES.txt"
        notices_data = notices_path.read_bytes()
        if not notices_data:
            raise ValueError(f"Empty notices file: {notices_path}")
        if program == "brisk-time":
            notices_text = notices_data.decode("utf-8")
            for required_notice in ("IANA Time Zone Database", "Public domain", "tzlocal", "Unicode CLDR"):
                if required_notice not in notices_text:
                    raise ValueError(f"Missing {required_notice!r} in {notices_path}")
        files[f"blood/upstream/{program}/NOTICES.txt"] = notices_data
    return files


def assert_no_forbidden(files):
    for name in files:
        lower = name.lower()
        for forbidden in FORBIDDEN_TOOLS:
            if forbidden in lower:
                raise ValueError(f"Forbidden tool must never be packaged: {name}")


def write_archive(path, files, ext):
    assert_no_forbidden(files)
    all_tools = (*TOOLS, *(p for p, _ in OWN_TOOLS))
    # Record SHA-256 checksums of all bundled executables in blood/SHA256SUMS.
    blood_sums = []
    for tool in all_tools:
        member = f"blood/{tool}{ext}"
        if member in files:
            blood_sums.append(f"{digest_bytes(files[member])}  {tool}{ext}\n")
    files = dict(files)
    files["blood/SHA256SUMS"] = "".join(blood_sums).encode("ascii")

    if path.suffix == ".zip":
        with zipfile.ZipFile(path, "w") as archive:
            for name, data in sorted(files.items()):
                archive.writestr(zipfile.ZipInfo(name), data, zipfile.ZIP_DEFLATED)
    else:
        executables = {"brisk", *("blood/" + t for t in all_tools)}
        with gzip.GzipFile(str(path), "wb", mtime=0) as stream, tarfile.open(
            fileobj=stream, mode="w"
        ) as archive:
            for name, data in sorted(files.items()):
                member = tarfile.TarInfo(name)
                member.size = len(data)
                member.mode = 0o755 if name in executables else 0o644
                archive.addfile(member, io.BytesIO(data))
    if read_archive(path) != files:
        raise ValueError(f"Archive failed byte comparison: {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("public", type=Path, help="0.4.0 public directory with SHA256SUMS")
    parser.add_argument("systems", nargs="+", choices=TARGETS)
    parser.add_argument(
        "--own-tools",
        type=Path,
        default=None,
        help="Folder with SHA256SUMS and local builds of " + ", ".join(p for p, _ in OWN_TOOLS),
    )
    parser.add_argument("--verify-only", action="store_true", help="check inputs without local builds")
    parser.add_argument("--out", type=Path, default=ROOT / "dist" / VERSION)
    args = parser.parse_args()
    if args.own_tools is None:
        if not args.verify_only:
            parser.error("--own-tools DIR is required unless --verify-only is given")
        print(
            "WARNING: --own-tools omitted. Skipping verification of locally built Blood programs.",
            file=sys.stderr,
        )
    allow_flat = len(args.systems) == 1
    sums = []
    for system in args.systems:
        ext = ".exe" if system == "windows-x64" else ""
        suffix = system + (".zip" if ext else ".tar.gz")
        files = upstream(args.public, suffix, ext)
        if args.own_tools is not None:
            own = own_tools(args.own_tools, system, ext, allow_flat=allow_flat)
            for dest, data in own.items():
                if dest in files:
                    raise ValueError(f"Duplicate archive member {dest}")
                files[dest] = data
        assert_no_forbidden(files)
        if args.verify_only:
            print(f"Verified {system} inputs")
            continue
        binary = ROOT / "target" / TARGETS[system] / "release" / ("brisk" + ext)
        files[binary.name] = binary.read_bytes()
        for pattern in ("LICENSE", "README.md", "docs/**/*", "examples/*.json*", "examples/*.csv",
                        "examples/*.toml", "examples/*.yaml", "examples/*.md", "examples/switches.rs"):
            for path in ROOT.glob(pattern):
                if path.is_file():
                    files[path.relative_to(ROOT).as_posix()] = path.read_bytes()
        args.out.mkdir(parents=True, exist_ok=True)
        path = args.out / f"brisk-{VERSION}-{suffix}"
        write_archive(path, files, ext)
        checksum = digest(path)
        sums.append(f"{checksum}  {path.name}\n")
        print(path.name, path.stat().st_size, "bytes", checksum)
    if sums:
        for name, version in (("install.ps1", f"$version = '{VERSION}'"), ("install.sh", f"version={VERSION}")):
            path = args.out / name
            script = (ROOT / name).read_text(encoding="utf-8")
            if script.splitlines().count("    " + version) != 1:
                raise ValueError(f"Update {name} to match Cargo.toml version {VERSION}")
            path.write_text(script, encoding="utf-8", newline="\n")
            checksum = digest(path)
            sums.append(f"{checksum}  {name}\n")
            print(name, path.stat().st_size, "bytes", checksum)
        (args.out / "SHA256SUMS").write_text("".join(sums), encoding="ascii", newline="\n")


if __name__ == "__main__":
    main()
