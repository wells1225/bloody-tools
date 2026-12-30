"""Build the local Blood programs and checksums consumed by package.py."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from package import OWN_TOOLS, ROOT, TARGETS, digest


BLOOD_REV = "f3fc22cb0beab5bef698feaf274a7d472deb61af"


def stage_bfzf_workspace(repo: Path, dest: Path) -> None:
    for path in (
        "apps/bfzf/package.blood",
        "apps/bfzf/main.blood",
        "pkg/fuzzy/package.blood",
        "pkg/fuzzy/fuzzy.blood",
        "pkg/fuzzy/fuzzy_query.blood",
    ):
        source = subprocess.check_output(
            ["git", "--no-replace-objects", "-C", repo, "cat-file", "blob", f"{BLOOD_REV}:{path}"]
        )
        file = dest / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(source)
    (dest / "workspace.blood").write_text(
        'Workspace { members: ["pkg/fuzzy", "apps/bfzf"] }\n', encoding="utf-8"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("system", choices=TARGETS)
    parser.add_argument("--source", type=Path, required=True, help="Local anomalyco/blood Git repository with v0.0.23")
    parser.add_argument("--compiler", type=Path, required=True, help="Blood 0.0.23 executable")
    parser.add_argument("--out", type=Path, required=True, help="New output directory for one system")
    args = parser.parse_args()
    compiler = args.compiler.resolve(strict=True)
    env = dict(os.environ, BLOOD_JOBS="2", BLOOD_THREADS="2", BLOOD_CPU="generic")
    version = subprocess.check_output([compiler, "--version"], env=env, text=True).split()
    if version[:2] != ["blood", "0.0.23"]:
        parser.error("Use the Blood 0.0.23 toolchain that matches tools/package.lock")
    dest = args.out.resolve()
    if dest.exists():
        parser.error(f"Choose a new output directory: {dest}")
    ext = ".exe" if args.system == "windows-x64" else ""
    tools = ROOT / "tools"
    subprocess.run([compiler, "pkg", "fetch", "--offline"], cwd=tools, env=env, check=True)
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        work = Path(tmp)
        upstream = work / "upstream"
        stage_bfzf_workspace(args.source.resolve(strict=True), upstream)
        builds = work / "builds"
        builds.mkdir()
        sums = []
        for program, _ in OWN_TOOLS:
            binary = builds / (program + ext)
            entry = program.replace("-", "_") + ".main"
            project = upstream if program == "bfzf" else tools
            subprocess.run(
                [compiler, "build", entry, "--db", work / f"{project.name}-db",
                 "--release", "--target", TARGETS[args.system], "-o", binary],
                cwd=project, env=env, check=True,
            )
            sums.append(f"{digest(binary)}  {binary.name}\n")
        (builds / "SHA256SUMS").write_text("".join(sums), encoding="ascii", newline="\n")
        builds.rename(dest)
    print(f"Built {args.system} tools in {dest}")


if __name__ == "__main__":
    main()
