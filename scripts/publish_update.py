"""Sign the files of a release and put them where `nmanga update` looks for them.

Run by `.github/workflows/publish.yml`, see `docs/dev/releasing.md`. `latest.json` goes last, once the
files are there for everyone, so that nobody is sent to a file that is missing.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import tomllib
import urllib.request
from pathlib import Path

ROOT_DIR = Path(__file__).parent.parent.absolute()
PUBLIC_KEY = ROOT_DIR / "crates" / "nmanga" / "update.pub"

# The same as `ADDRESS` in `self_update.rs`, which the bucket is behind.
ADDRESS = "https://ember.serik.at/nmanga"
BUCKET = "s3://ember.serik.at/nmanga"
ENDPOINT = "https://s3.eu-central-1.wasabisys.com"

# The platforms are those of `platform` in `self_update.rs`. Newer versions take the zip, which has
# `nmanga` and `nmanga-gui`. 0.1.0 only knows `files`, so without those it can never update.
FILES = {
    "files": {
        "linux-x64": "nmanga-linux-x64",
        "macos-arm64": "nmanga-macos-arm64",
        "windows-x64": "nmanga-windows-x64.exe",
    },
    "archives": {
        "linux-x64": "nmanga-linux-x64.zip",
        "macos-arm64": "nmanga-macos-arm64.zip",
        "windows-x64": "nmanga-windows-x64.zip",
    },
}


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

secret = os.environ.get("MINISIGN_KEY", "").strip()
if not secret:
    sys.exit("MINISIGN_KEY is not set")

files = {kind: {} for kind in FILES}
with tempfile.TemporaryDirectory() as folder:
    key = Path(folder) / "minisign.key"
    key.touch(mode=0o600)
    key.write_text(f"{secret}\n")
    for kind, names in FILES.items():
        # Signed too, so that neither can be passed off as the other.
        suffix = " zip" if kind == "archives" else ""
        for platform, name in names.items():
            file = args.folder / name
            files[kind][platform] = {
                "path": f"v{version}/{name}",
                "size": file.stat().st_size,
                "signature": sign(file, f"nmanga {version} {platform}{suffix}", key),
            }

manifest = args.folder / "latest.json"
notes = f"https://github.com/noaione/nmanga-rs/releases/tag/{args.tag}"
manifest.write_text(json.dumps({"version": version, "notes": notes, **files}, indent=2))
if args.dry_run:
    print(manifest.read_text())
    sys.exit(0)

for name in (name for names in FILES.values() for name in names.values()):
    path = f"v{version}/{name}"
    cache = "public, max-age=31536000, immutable"
    upload(args.folder / name, path, cache, "application/octet-stream")
    if download(path) != (args.folder / name).read_bytes():
        sys.exit(f"{ADDRESS}/{path} is not the file that was uploaded, latest.json was not changed")

upload(manifest, "latest.json", "no-cache", "application/json")
if download("latest.json") != manifest.read_bytes():
    sys.exit(f"{ADDRESS}/latest.json is still the old one, is it cached?")
print(f"nmanga {version} is out")
