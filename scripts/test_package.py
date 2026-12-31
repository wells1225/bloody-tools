"""Synthetic tests for scripts/package.py own-tools packaging, checksums, modes, and exclusions."""

import gzip
import hashlib
import io
import json
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import package as pkg


def make_archive(path: Path, members: dict[str, bytes]) -> str:
    if path.suffix == ".zip":
        with zipfile.ZipFile(path, "w") as zf:
            for name, data in sorted(members.items()):
                zf.writestr(zipfile.ZipInfo(name), data, zipfile.ZIP_DEFLATED)
    else:
        with gzip.GzipFile(str(path), "wb", mtime=0) as gz, tarfile.open(fileobj=gz, mode="w") as tf:
            for name, data in sorted(members.items()):
                info = tarfile.TarInfo(name)
                info.size = len(data)
                info.mode = 0o644
                tf.addfile(info, io.BytesIO(data))
    return pkg.digest(path)


def make_public_dir(public: Path, systems: tuple[str, ...]) -> None:
    public.mkdir(parents=True, exist_ok=True)
    sums = []
    for system in systems:
        ext = ".exe" if system == "windows-x64" else ""
        suffix = system + (".zip" if ext else ".tar.gz")
        a1 = public / f"bloody-tools-0.4.0-{suffix}"
        sums.append(
            f"{make_archive(a1, {'THIRD-PARTY.txt': b'tp', 'licenses/rust-std.html.gz': b'gz'})}  {a1.name}\n"
        )
        data_members = {"README.md": b"blood-data"}
        sources = {}
        for t in ("bcsv", "btoml", "bsort", "bjq"):
            data_members[t + ext] = f"bin-{t}".encode()
            sources[t] = {"filename": t + ext, "archive_sha256": "a" * 64,
                          "installed_sha256": pkg.digest_bytes(data_members[t + ext]),
                          "bytes": len(data_members[t + ext])}
            data_members[f"upstream/{t}/LICENSE"] = b"MIT"
            data_members[f"upstream/{t}/README.md"] = b"Upstream instructions\n"
            data_members[f"upstream/{t}/UNICODE-LICENSE.txt"] = b"Unicode"
        data_members["sources.json"] = json.dumps(sources).encode()
        a2 = public / f"blood-data-0.3.0-{suffix}"
        sums.append(f"{make_archive(a2, data_members)}  {a2.name}\n")

        browser_members = {
            "blood-browser" + ext: b"bin-browser",
            "README.md": f"Check the extracted browser.\n{pkg.digest_bytes(b'bin-browser')}\n".encode(),
            "LICENSE": b"MIT",
            "NOTICES.txt": b"Browser notices",
        }
        a3 = public / f"blood-browser-0.1.12-{suffix}"
        sums.append(f"{make_archive(a3, browser_members)}  {a3.name}\n")
    (public / "SHA256SUMS").write_text("".join(sums), encoding="ascii")


def main() -> int:
    systems = ("windows-x64", "linux-x86_64", "macos-arm64")
    packages = tomllib.loads((pkg.ROOT / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    versions = {item["name"]: item["version"] for item in packages}
    with tempfile.TemporaryDirectory(prefix="bloody_tools_pkg_test_") as tmp:
        td = Path(tmp)
        public = td / "public"
        make_public_dir(public, systems)

        own_dir = td / "own-tools"
        own_sums = []
        for system in systems:
            ext = ".exe" if system == "windows-x64" else ""
            sdir = own_dir / system
            sdir.mkdir(parents=True)
            for prog, _ in pkg.OWN_TOOLS:
                p = sdir / (prog + ext)
                p.write_bytes(f"built-{prog}-{system}".encode())
                own_sums.append(f"{pkg.digest(p)}  {system}/{p.name}\n")
            # Deliberately plant forbidden tools in the same input folder to verify exclusion by name!
            for forbidden in ("bloody-tools-memory-lock-test", "bloody-tools-git"):
                fp = sdir / (forbidden + ext)
                fp.write_bytes(f"forbidden-{forbidden}-{system}".encode())
                own_sums.append(f"{pkg.digest(fp)}  {system}/{fp.name}\n")
        (own_dir / "SHA256SUMS").write_text("".join(own_sums), encoding="ascii")

        # 1. Verify packaging for all 3 OSes (zip for Windows, tar.gz with 0o755 for Linux & macOS)
        for system in systems:
            ext = ".exe" if system == "windows-x64" else ""
            suffix = system + (".zip" if ext else ".tar.gz")
            files = pkg.upstream(public, suffix, ext)
            files.update(pkg.own_tools(own_dir, system, ext))
            files["bloody-tools" + ext] = b"bloody-tools-core"
            out = td / f"bloody-tools-test-{suffix}"
            pkg.write_archive(out, files, ext)

            archived = pkg.read_archive(out)
            notices = archived["THIRD-PARTY.txt"].decode("utf-8")
            for crate in ("errno", "equivalent", "hashbrown", "indexmap", "toml_edit", "toml_writer"):
                assert f"{crate} {versions[crate]}" in notices, f"missing {crate} notice on {system}"
            assert archived["licenses/rust-std.html.gz"] == b"gz"
            for name in ("bfzf", "bloody-tools-yaml", "bloody-tools-markdown"):
                assert archived[f"blood/{name}{ext}"] == f"built-{name}-{system}".encode()
                assert b"Anomaly" in archived[f"blood/upstream/{name}/NOTICES.txt"]
            assert b"Copyright (c) 2026 Anomaly" in archived["blood/upstream/bfzf/LICENSE"]
            assert archived["blood/upstream/bloody-tools-yaml/LICENSE"] == (pkg.ROOT / "LICENSE").read_bytes()
            assert archived["blood/upstream/bloody-tools-markdown/LICENSE"] == (pkg.ROOT / "LICENSE").read_bytes()
            # Every own tool is packaged with LICENSE, NOTICES.txt, and listed in blood/SHA256SUMS
            blood_sums = pkg.parse_checksums(
                Path(td / f"sums_{system}")
                if not (td / f"sums_{system}").write_bytes(archived["blood/SHA256SUMS"])
                else (td / f"sums_{system}")
            )
            for prog, _ in pkg.OWN_TOOLS:
                member = f"blood/{prog}{ext}"
                assert member in archived, f"missing {member} in {system}"
                assert f"blood/upstream/{prog}/LICENSE" in archived
                assert f"blood/upstream/{prog}/NOTICES.txt" in archived
                assert blood_sums.get(prog + ext) == hashlib.sha256(archived[member]).hexdigest()
            # Time notices must carry IANA public domain, tzlocal MIT, and Unicode CLDR
            time_notices = archived["blood/upstream/bloody-tools-time/NOTICES.txt"].decode("utf-8")
            for req in ("IANA Time Zone Database", "Public domain", "tzlocal", "Unicode CLDR"):
                assert req in time_notices, f"missing {req!r} in bloody-tools-time NOTICES.txt"

            # Explicitly test by name that lock-test and bloody-tools-git are NEVER packaged!
            for member in archived:
                assert "bloody-tools-memory-lock-test" not in member.lower(), f"lock test leaked: {member}"
                assert "bloody-tools-git" not in member.lower(), f"bloody-tools-git leaked: {member}"

            # Verify execute bit (0o755) on all bundled executables in Linux & macOS tar.gz archives
            if not ext:
                with tarfile.open(out) as tf:
                    modes = {m.name: m.mode for m in tf.getmembers()}
                for prog, _ in pkg.OWN_TOOLS:
                    assert modes[f"blood/{prog}"] == 0o755, f"missing +x on blood/{prog} in {system}"
                assert modes["bloody-tools"] == 0o755
                assert modes["blood/SHA256SUMS"] == 0o644

        # 2. Verify tampered checksum is rejected
        for name in ("bloody-tools-memory", "bfzf", "bloody-tools-yaml", "bloody-tools-markdown"):
            binary = own_dir / "windows-x64" / f"{name}.exe"
            original = binary.read_bytes()
            binary.write_bytes(b"tampered")
            try:
                pkg.own_tools(own_dir, "windows-x64", ".exe")
                raise AssertionError(f"Expected checksum failure for {binary.name}")
            except ValueError as exc:
                assert "checksum" in str(exc).lower() and binary.name in str(exc)
            binary.write_bytes(original)

        # 3. Verify assert_no_forbidden explicitly blocks bloody-tools-memory-lock-test and bloody-tools-git
        for forbidden in ("blood/bloody-tools-memory-lock-test", "blood/bloody-tools-git.exe"):
            try:
                pkg.assert_no_forbidden({forbidden: b"x"})
                raise AssertionError(f"Expected forbidden refusal for {forbidden}")
            except ValueError:
                pass

        # 4. Finding #16: flat --own-tools folder is refused when packaging for >1 system
        flat_dir = td / "flat-own"
        flat_dir.mkdir()
        flat_sums = []
        for prog, _ in pkg.OWN_TOOLS:
            fp = flat_dir / prog
            fp.write_bytes(f"flat-{prog}".encode())
            flat_sums.append(f"{pkg.digest(fp)}  {prog}\n")
        (flat_dir / "SHA256SUMS").write_text("".join(flat_sums), encoding="ascii")
        # Single system allows flat folder
        assert len(pkg.own_tools(flat_dir, "linux-x86_64", "", allow_flat=True)) > 0
        # Multi-system CLI run refuses flat folder
        multi = subprocess.run(
            [
                sys.executable,
                "-B",
                "-X",
                "utf8",
                str(Path(__file__).resolve().parent / "package.py"),
                str(public),
                "linux-x86_64",
                "macos-arm64",
                "--own-tools",
                str(flat_dir),
                "--verify-only",
            ],
            capture_output=True,
            text=True,
        )
        assert multi.returncode != 0, f"expected multi-system flat refusal: {multi.stdout} {multi.stderr}"
        assert "flat --own-tools" in multi.stderr, multi.stderr

        # 5. Finding A: omitting --own-tools fails unless --verify-only is given
        refused = subprocess.run(
            [
                sys.executable,
                "-B",
                "-X",
                "utf8",
                str(Path(__file__).resolve().parent / "package.py"),
                str(public),
                "linux-x86_64",
            ],
            capture_output=True,
            text=True,
        )
        assert refused.returncode != 0, f"expected refusal without --own-tools: {refused.stdout} {refused.stderr}"
        assert "--own-tools" in refused.stderr, refused.stderr

        warn = subprocess.run(
            [
                sys.executable,
                "-B",
                "-X",
                "utf8",
                str(Path(__file__).resolve().parent / "package.py"),
                str(public),
                "linux-x86_64",
                "--verify-only",
            ],
            capture_output=True,
            text=True,
        )
        assert warn.returncode == 0, f"verify-only without --own-tools failed: {warn.stderr}"
        assert "WARNING: --own-tools omitted" in warn.stderr, warn.stderr

    print("ok: scripts/package.py own-tools packaging, checksums, modes, notices, and exclusions")
    return 0


if __name__ == "__main__":
    sys.exit(main())
