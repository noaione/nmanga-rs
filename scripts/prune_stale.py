#!/usr/bin/env python3
"""Delete superseded build folders under target/ (Cargo 1.100+ layout).

Run from the project root. Lists what is stale, then asks before deleting.
"""

import argparse
import filecmp
import json
import shlex
import shutil
import subprocess
import sys
import time
from pathlib import Path

DEFAULT = ["cargo build", "cargo test --no-run"]

ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument("-c", "--command", action="append",
                help="cargo command whose output to keep (repeatable)")
ap.add_argument("-y", "--yes", action="store_true", help="delete without asking")
ap.add_argument("--incremental-days", type=float, metavar="N",
                help="also delete incremental caches not compiled for N days")
args = ap.parse_args()


def run(cmd):
    done = subprocess.run(cmd, stdout=subprocess.PIPE, text=True)
    if done.returncode:
        sys.exit(f"Command failed, nothing deleted: {shlex.join(cmd)}")
    return done.stdout


meta = json.loads(run(["cargo", "metadata", "--format-version=1", "--no-deps"]))
bases = [Path(meta[k]) for k in ("build_directory", "target_directory") if meta.get(k)]


def inside(p):
    return any(b in p.parents for b in bases)


def is_unit(p):
    return p.parent.parent.name == "build" and (p / "fingerprint").is_dir()


live, uplifted, roots = set(), set(), set()
for command in args.command or DEFAULT:
    cmd = shlex.split(command)
    at = cmd.index("--") if "--" in cmd else len(cmd)
    cmd.insert(at, "--message-format=json-render-diagnostics")
    for line in run(cmd).splitlines():
        if not line.startswith("{"):
            continue
        msg = json.loads(line)
        paths = [*msg.get("filenames", []), msg.get("out_dir"), msg.get("executable")]
        for p in map(Path, filter(None, paths)):
            if not inside(p):
                continue
            unit = next((u for u in (p, *p.parents) if is_unit(u)), None)
            if unit:
                live.add(unit)
                roots.add(unit.parent.parent)
            elif p.is_file():  # a copy or hardlink in target/<profile>/
                uplifted.add(p)
                roots.update(d / "build" for d in (p.parent, p.parent.parent)
                             if (d / "build").is_dir())

units = {u for r in roots for u in r.glob("*/*") if is_unit(u)}

# Binaries are reported by their uplifted path; find the unit with the same file.
for u in units - live:
    for f in u.glob("out/*"):
        if any(f.is_file() and f.stat().st_size == p.stat().st_size
               and filecmp.cmp(f, p, shallow=False) for p in uplifted):
            live.add(u)

if not live:
    sys.exit("No current new-layout builds found; nothing deleted.")

stale = sorted(units - live)
if args.incremental_days is not None:
    cutoff = time.time() - args.incremental_days * 86400
    stale += sorted(d for r in roots for d in r.parent.glob("incremental/*")
                    if d.is_dir() and d.stat().st_mtime < cutoff)

if not stale:
    sys.exit(print("Nothing stale."))


def size(d):
    return sum(f.stat().st_size for f in d.rglob("*") if f.is_file())


total = 0
for d in stale:
    n = size(d)
    total += n
    print(f"{n / 1e6:8.1f} MB  {d}")
print(f"{len(stale)} folders, {total / 1e6:.1f} MB ({len(live)} current builds kept)")

if not args.yes:
    if not sys.stdin.isatty() or input("Delete? [y/N] ").strip().lower() != "y":
        sys.exit(print("Nothing deleted."))
for d in stale:
    shutil.rmtree(d)
print("Deleted.")
