"""Sign the files of a release and put them where `nmanga update` looks for them.

Run by `.github/workflows/publish.yml`, see `docs/dev/releasing.md`. `manifest.json` goes last, once
the files are there for everyone, so that nobody is sent to a file that is missing.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

ROOT_DIR = Path(__file__).parent.parent.absolute()
PUBLIC_KEY = ROOT_DIR / "crates" / "nmanga" / "update.pub"

# The same as `ADDRESS` in `self_update.rs`, which the bucket is behind.
ADDRESS = "https://ember.serik.at/nmanga"
BUCKET = "s3://ember.serik.at/nmanga"
ENDPOINT = "https://s3.eu-central-1.wasabisys.com"

# The platforms and the format are those of `self_update.rs`.
ZIPS = {
    "linux-x64": "nmanga-linux-x64.zip",
    "macos-arm64": "nmanga-macos-arm64.zip",
    "windows-x64": "nmanga-windows-x64.zip",
}
# The oldest version that can install this release. The one before it has to be able to, so raise this at
# most to that. Older ones are sent to that one first.
NEEDS = "0.1.0"

# 0.1.0 only knows `latest.json` with `nmanga` on its own. It is sent to this version, which knows
# `manifest.json`, so `latest.json` stays as it is after that.
LAST_OLD = "0.2.0"
OLD_FILES = {
    "linux-x64": "nmanga-linux-x64",
    "macos-arm64": "nmanga-macos-arm64",
    "windows-x64": "nmanga-windows-x64.exe",
}


def number(version: str) -> tuple[int, ...]:
    """To compare versions. A pre-release is an error, as it is no update."""
    return tuple(int(part) for part in version.split("."))


def sign(file: Path, comment: str, key: Path) -> str:
    signature = file.with_name(f"{file.name}.minisig")
    command = ["minisign", "-S", "-s", key, "-m", file, "-x", signature, "-t", comment]
    subprocess.run(command, check=True)
    # With the key that is in the binaries, or they would refuse the update.
    command = ["minisign", "-V", "-p", PUBLIC_KEY, "-m", file, "-x", signature]
    subprocess.run(command, check=True)
    return signature.read_text()


def upload(file: Path, path: str, cache: str, content_type: str) -> None:
    command = ["aws", "s3", "cp", file, f"{BUCKET}/{path}", "--endpoint-url", ENDPOINT]
    command += ["--cache-control", cache, "--content-type", content_type, "--no-progress"]
    # Newer versions of the tool add checksums that not every other S3 takes.
    env = os.environ | {"AWS_REQUEST_CHECKSUM_CALCULATION": "when_required"}
    subprocess.run(command, check=True, env=env)


def download(path: str) -> bytes:
    request = urllib.request.Request(f"{ADDRESS}/{path}", headers={"User-Agent": "nmanga-publish"})
    with urllib.request.urlopen(request, timeout=300) as answer:
        return answer.read()


def published() -> list[dict]:
    """The releases that are in the manifest by now."""
    try:
        return json.loads(download("manifest.json"))["releases"]
    except urllib.error.HTTPError as error:
        # Wasabi says 403 for a file that is missing. Later on, going on would lose releases.
        if is_old and error.code in (403, 404):
            return []
        raise


def with_steps(releases: list[dict]) -> list[dict]:
    """The newest release, and the older ones that some version has to install first."""
    kept = []
    for release in sorted(releases, key=lambda release: number(release["version"]), reverse=True):
        if not kept or number(release["needs"]) < number(kept[-1]["needs"]):
            kept.append(release)
    return kept


parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
parser.add_argument("tag", help="The tag of the release, such as v1.0.0")
parser.add_argument("folder", type=Path, help="The folder with the binaries and zips")
parser.add_argument("--dry-run", action="store_true", help="Sign, but upload nothing")
args = parser.parse_args()

version = args.tag.removeprefix("v")
built = tomllib.loads((ROOT_DIR / "Cargo.toml").read_text())["workspace"]["package"]["version"]
if version != built:
    # The binaries would offer the same update again and again.
    sys.exit(f"the tag is {args.tag}, but the version in Cargo.toml is {built}")

is_old = number(version) <= number(LAST_OLD)

others = [release for release in published() if release["version"] != version]
if others and number(NEEDS) > max(number(release["version"]) for release in others):
    sys.exit(f"NEEDS is {NEEDS}, but there is no such release to install first")

secret = os.environ.get("MINISIGN_KEY", "").strip()
if not secret:
    sys.exit("MINISIGN_KEY is not set")


def signed(name: str, comment: str) -> dict:
    file = args.folder / name
    return {
        "path": f"v{version}/{name}",
        "size": file.stat().st_size,
        "signature": sign(file, comment, key),
    }


with tempfile.TemporaryDirectory() as folder:
    key = Path(folder) / "minisign.key"
    key.touch(mode=0o600)
    key.write_text(f"{secret}\n")
    files = [
        {"platform": platform, "format": "zip"} | signed(name, f"nmanga {version} {platform} zip")
        for platform, name in ZIPS.items()
    ]
    old_files = {
        platform: signed(name, f"nmanga {version} {platform}")
        for platform, name in OLD_FILES.items()
        if is_old
    }

notes = f"https://github.com/noaione/nmanga-rs/releases/tag/{args.tag}"
release = {"version": version, "notes": notes, "needs": NEEDS, "files": files}
lists = {"manifest.json": {"releases": with_steps([release, *others])}}
if is_old:
    lists["latest.json"] = {"version": version, "notes": notes, "files": old_files}
for name, content in lists.items():
    (args.folder / name).write_text(json.dumps(content, indent=2))
if args.dry_run:
    print(json.dumps(lists, indent=2))
    sys.exit(0)

for file in [*files, *old_files.values()]:
    path = file["path"]
    local = args.folder / Path(path).name
    upload(local, path, "public, max-age=31536000, immutable", "application/octet-stream")
    if download(path) != local.read_bytes():
        sys.exit(f"{ADDRESS}/{path} is not the file that was uploaded, no list was changed")

for name in lists:
    upload(args.folder / name, name, "no-cache", "application/json")
    if download(name) != (args.folder / name).read_bytes():
        sys.exit(f"{ADDRESS}/{name} is still the old one, is it cached?")
print(f"nmanga {version} is out")
