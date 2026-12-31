"""Collect tested native packages without repacking them or replacing the checked installers."""

import argparse
import json
from pathlib import Path
import re
import shutil
import stat
import sys
import tarfile
import tempfile
import zipfile

if __package__:
    from . import package as pkg, signing
else:
    import package as pkg
    import signing

CHECKS = {"windows-x64": "authenticode", "macos-arm64": "notarized", "linux-x86_64": "checksums"}
INSTALLERS = {"windows-x64": "install.ps1", "linux-x86_64": "install.sh"}


def archive_name(system):
    ext = ".zip" if system == "windows-x64" else ".tar.gz"
    return f"bloody-tools-{pkg.VERSION}-{system}{ext}"


def checked_programs(archive, system):
    windows = system == "windows-x64"
    ext = ".exe" if windows else ""
    programs = {"bloody-tools" + ext, *("blood/" + name + ext for name in pkg.ALL_TOOLS)}
    if windows:
        with zipfile.ZipFile(archive) as z:
            if any(m.is_dir() or stat.S_IFMT(m.external_attr >> 16) not in (0, stat.S_IFREG)
                   or m.orig_filename != m.filename for m in z.infolist()):
                raise ValueError(f"Unexpected non-file or renamed entry in {archive.name}")
            names = z.namelist()
            executable = {n for n in names if n.lower().endswith(signing.WINDOWS_EXECUTABLES)}
    else:
        with tarfile.open(archive, "r:gz") as z:
            members = z.getmembers()
            if not all(m.isfile() for m in members):
                raise ValueError(f"Unexpected non-file in {archive.name}")
            names = [m.name for m in members]
            executable = {m.name for m in members if m.mode & 0o111}
    pkg.assert_no_forbidden(names)
    if len(set(n.casefold() for n in names)) != len(names) or executable != programs:
        raise ValueError(f"Unexpected program inventory or duplicate entry in {archive.name}")
    for name in names:
        if "\\" in name or ":" in name or any(not p or p.endswith((" ", ".")) for p in name.split("/")):
            raise ValueError(f"Unexpected archive path in {archive.name}")
        if name.startswith("blood/") and name.count("/") == 1:
            if name not in programs and name not in {"blood/SHA256SUMS", "blood/sources.json"}:
                raise ValueError(f"Unexpected file beside the Blood tools in {archive.name}")

    data = pkg.read_archive(archive)
    checksums = []
    for tool in pkg.ALL_TOOLS:
        name = tool + ext
        checksums.append(f"{pkg.digest_bytes(data['blood/' + name])}  {name}")
    if sorted(data.get("blood/SHA256SUMS", b"").decode("ascii").splitlines()) != sorted(checksums):
        raise ValueError(f"Incorrect Blood checksums in {archive.name}")
    if not all(data.get(name) for name in programs):
        raise ValueError(f"Empty executable in {archive.name}")
    pkg.checked_sources(data, ext)
    return {name: data[name] for name in sorted(programs)}


def check_installers(folder, system, verification):
    for name, expected in pkg.installer_files().items():
        actual = (folder / name).read_bytes()
        if verification == "authenticode" and name == "install.ps1":
            body, marker, block = actual.replace(b"\r\n", b"\n").partition(b"\n# SIG # Begin signature block\n")
            if (not marker or not block.rstrip().endswith(b"# SIG # End signature block")
                    or not all(line.startswith(b"# ") for line in block.splitlines())):
                raise ValueError("Expected a signed PowerShell installer")
            actual, expected = body.rstrip(b"\n"), expected.rstrip(b"\n")
        if actual != expected:
            raise ValueError(f"{name} differs from the release source on {system}")


def checked_manifest(folder, system):
    names = {archive_name(system), *INSTALLERS.values()}
    for name in names | {"SHA256SUMS"}:
        path = folder / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f"Expected a regular file at {path}")
    sums = (folder / "SHA256SUMS").read_bytes()
    expected = [f"{pkg.digest(folder / name)}  {name}" for name in names]
    if sorted(sums.decode("ascii").splitlines()) != sorted(expected):
        raise ValueError(f"Expected checksums for one native package and both installers in {folder}")
    return pkg.digest_bytes(sums)


def receipt(system, digest, allow_unsigned_windows):
    verification = "checksums" if system == "windows-x64" and allow_unsigned_windows else CHECKS[system]
    return {"platform": system, "version": pkg.VERSION, "verification": verification,
            "manifest_sha256": digest}


def check_signatures(programs, installer, fingerprint):
    with tempfile.TemporaryDirectory(prefix="bloody-tools-check-") as tmp:
        stage = Path(tmp)
        for name, data in programs.items():
            path = stage / name
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(data)
            if sys.platform == "win32":
                signing.verify_windows(path, fingerprint)
            else:
                path.chmod(0o755)
                signing.codesign(path, fingerprint, fresh=False, notarized=True)
        if sys.platform == "win32":
            signing.verify_windows(installer, fingerprint)


def check_native(archive, fingerprint, *, allow_unsigned_windows=False):
    systems = {"win32": "windows-x64", "darwin": "macos-arm64", "linux": "linux-x86_64"}
    system = systems.get(sys.platform)
    if system is None or archive.name != archive_name(system):
        raise ValueError("Use the release archive built for this host and version")
    if allow_unsigned_windows:
        if system != "windows-x64" or fingerprint is not None:
            raise ValueError("--allow-unsigned-windows requires a Windows archive without --expect-signed")
    elif system == "linux-x86_64":
        if fingerprint is not None:
            raise ValueError("Linux release checks use checksums only")
    elif not fingerprint or not re.fullmatch(r"[0-9A-Fa-f]{40}", fingerprint):
        raise ValueError("Supply the public signing certificate fingerprint with --expect-signed")
    proof = receipt(system, checked_manifest(archive.parent, system), allow_unsigned_windows)
    programs = checked_programs(archive, system)
    if fingerprint:
        check_signatures(programs, archive.with_name("install.ps1"), fingerprint)
    check_installers(archive.parent, system, proof["verification"])
    return proof


def assemble(source, output, *, allow_unsigned_windows=False):
    signing.require_fresh(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        stage = Path(tmp) / "release"
        stage.mkdir()
        for system in CHECKS:
            native = source / system
            proof = json.loads((source / f"{system}.json").read_bytes())
            copied = Path(tmp) / system
            copied.mkdir()
            archive = archive_name(system)
            for name in [archive, *INSTALLERS.values(), "SHA256SUMS"]:
                path = native / name
                if path.is_symlink() or not path.is_file():
                    raise ValueError(f"Expected a regular file at {path}")
                shutil.copyfile(path, copied / name)
            expected = receipt(system, checked_manifest(copied, system), allow_unsigned_windows)
            if proof != expected:
                raise ValueError(f"Package does not match its native smoke receipt for {system}")
            checked_programs(copied / archive, system)
            check_installers(copied, system, expected["verification"])
            (copied / archive).rename(stage / archive)
            if system in INSTALLERS:
                name = INSTALLERS[system]
                (copied / name).rename(stage / name)
        sums = "".join(f"{pkg.digest(f)}  {f.name}\n" for f in sorted(stage.iterdir()))
        (stage / "SHA256SUMS").write_bytes(sums.encode("ascii"))
        signing.require_fresh(output)
        stage.rename(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("source", type=Path, help="Native package folders and trusted smoke receipts")
    parser.add_argument("--out", type=Path, required=True, help="New directory for the six release assets")
    parser.add_argument("--allow-unsigned-windows", action="store_true",
                        help="Require the checksum-only Windows receipt and the unmodified source installer")
    args = parser.parse_args()
    try:
        assemble(args.source, args.out, allow_unsigned_windows=args.allow_unsigned_windows)
    except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile) as exc:
        parser.error(str(exc))
    print(f"Assembled Bloody Tools {pkg.VERSION} in {args.out}")


if __name__ == "__main__":
    main()
