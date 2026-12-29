"""Assemble one release directory from native builds and verified 0.4.0 inputs."""

import argparse
import gzip
import hashlib
import io
from pathlib import Path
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


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_archive(path):
    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as archive:
            return {m.filename: archive.read(m) for m in archive.infolist() if not m.is_dir()}
    with tarfile.open(path) as archive:
        return {m.name: archive.extractfile(m).read() for m in archive if m.isfile()}


def upstream(folder, suffix, ext):
    sums = (folder / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    files = {}
    for name in ("brisk-0.4.0", "blood-data-0.3.0", "blood-browser-0.1.12"):
        path = folder / f"{name}-{suffix}"
        if [s.split()[0] for s in sums if s.split()[1:] == [path.name]] != [digest(path)]:
            raise ValueError(f"Missing, repeated or incorrect checksum for {path.name}")
        for entry, data in read_archive(path).items():
            if name == "brisk-0.4.0":
                if entry != "THIRD-PARTY.txt" and not entry.startswith("licenses/"):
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


def write_archive(path, files):
    if path.suffix == ".zip":
        with zipfile.ZipFile(path, "w") as archive:
            for name, data in sorted(files.items()):
                archive.writestr(zipfile.ZipInfo(name), data, zipfile.ZIP_DEFLATED)
    else:
        executables = {"brisk", *("blood/" + t for t in TOOLS)}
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
    parser.add_argument("--verify-only", action="store_true", help="check inputs without local builds")
    parser.add_argument("--out", type=Path, default=ROOT / "dist" / VERSION)
    args = parser.parse_args()
    sums = []
    for system in args.systems:
        ext = ".exe" if system == "windows-x64" else ""
        suffix = system + (".zip" if ext else ".tar.gz")
        files = upstream(args.public, suffix, ext)
        if args.verify_only:
            print(f"Verified {system} inputs")
            continue
        binary = ROOT / "target" / TARGETS[system] / "release" / ("brisk" + ext)
        files[binary.name] = binary.read_bytes()
        for pattern in ("LICENSE", "README.md", "docs/**/*", "examples/*.json*", "examples/*.csv",
                        "examples/*.toml", "examples/switches.rs"):
            for path in ROOT.glob(pattern):
                if path.is_file():
                    files[path.relative_to(ROOT).as_posix()] = path.read_bytes()
        args.out.mkdir(parents=True, exist_ok=True)
        path = args.out / f"brisk-{VERSION}-{suffix}"
        write_archive(path, files)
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
