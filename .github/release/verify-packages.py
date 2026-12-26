#!/usr/bin/env python3
"""Package workspace versions that are absent from the crates.io sparse index."""

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path


def index_path(name: str) -> str:
    name = name.lower()
    if len(name) <= 2:
        return f"{len(name)}/{name}"
    if len(name) == 3:
        return f"3/{name[0]}/{name}"
    return f"{name[:2]}/{name[2:4]}/{name}"


def published(names: list[str], index: str) -> dict[str, set[str]]:
    versions: dict[str, set[str]] = {}
    for name in names:
        path = Path(tempfile.mkdtemp()) / name
        result = subprocess.run(
            ["curl", "--disable", "--silent", "--show-error", "--retry", "4",
             "--retry-connrefused", "-o", str(path), "-w", "%{http_code}",
             f"{index.rstrip('/')}/{index_path(name)}"],
            text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if result.returncode:
            raise RuntimeError(f"crates.io sparse index request failed for {name}: {result.stderr.strip()}")
        status = result.stdout.strip()
        if status == "404":
            versions[name] = set()
        elif status == "200":
            versions[name] = {json.loads(line)["vers"] for line in path.read_text().splitlines() if line}
        else:
            raise RuntimeError(f"crates.io index returned {status or 'no status'} for {name}")
        path.unlink(missing_ok=True)
        path.parent.rmdir()
    return versions


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--index", default="https://index.crates.io")
    args = parser.parse_args()
    try:
        metadata = json.loads(subprocess.run(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            check=True, stdout=subprocess.PIPE, text=True).stdout)
        crates = {p["name"]: p["version"] for p in metadata["packages"] if p["publish"] != []}
        if not crates:
            raise ValueError("the workspace has no publishable crate")
        versions = published(list(crates), args.index)
        specs = [f"{name}@{version}" for name, version in crates.items()
                 if version not in versions[name]]
        if not specs:
            print("verify packages: crates.io has every workspace crate version")
            return 0
        print(f"verify packages: {' '.join(specs)}", flush=True)
        subprocess.run(["cargo", "package", "--locked", *sum((["-p", spec] for spec in specs), [])], check=True)
    except (ValueError, OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f"verify packages: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
