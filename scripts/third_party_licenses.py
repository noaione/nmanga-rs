"""Write the licenses of everything that is in the released binaries into one file.

    python3 scripts/third_party_licenses.py THIRD-PARTY-LICENSES.txt

The texts are those in the sources that `Cargo.lock` names. A crate that has none gets the text in
`licenses/` for the license it says it has, and one without that is an error.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = ["x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc", "aarch64-apple-darwin"]
FEATURES = "cuda,hip,metal,vulkan,gui,self-update"
# Not from Cargo, see `scripts/build-dav1d.sh` and `crates/nmanga-gui/src/look.rs`.
OTHERS = {
    "dav1d": ROOT / "licenses/dav1d.txt",
    "the PP-OCRv6 models": ROOT / "licenses/PP-OCRv6.txt",
    "the font Inter": ROOT / "crates/nmanga-gui/fonts/OFL.txt",
}
# For crates without a text, in the order of preference.
STANDARD = {
    "MPL-2.0": ROOT / "LICENSE",
    "Apache-2.0": ROOT / "licenses/Apache-2.0.txt",
    "MIT": ROOT / "licenses/MIT.txt",
    "BSD-3-Clause": ROOT / "licenses/BSD-3-Clause.txt",
    "BSL-1.0": ROOT / "licenses/BSL-1.0.txt",
}

NAME = re.compile(r"licen[cs]e|copying|copyright|notice|patents|readme\.ijg", re.IGNORECASE)
CODE = {".rs", ".py", ".sh", ".toml", ".json", ".c", ".h", ".jpg", ".png"}
# Their files are not in the binary.
SKIPPED = {".git", "target", "tests", "test", "testing", "benches", "examples", "fuzz"}


def packages() -> list[dict]:
    """Those that are linked into the binary on any of the systems."""
    found = {}
    for target in TARGETS:
        command = ["cargo", "metadata", "--format-version", "1", "--locked"]
        command += ["--manifest-path", str(ROOT / "crates/nmanga/Cargo.toml")]
        command += ["--features", FEATURES, "--filter-platform", target]
        data = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
        by_id = {package["id"]: package for package in data["packages"]}
        nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
        todo, seen = [data["resolve"]["root"]], set()
        while todo:
            at = todo.pop()
            if at in seen:
                continue
            seen.add(at)
            for dep in nodes[at]["deps"]:
                if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                    todo.append(dep["pkg"])
        # Those without a source are our own.
        found.update({at: by_id[at] for at in seen if by_id[at]["source"]})
    return sorted(found.values(), key=lambda package: (package["name"], package["version"]))


def files_in(folder: Path) -> list[Path]:
    found = []
    for place, folders, names in os.walk(folder):
        folders[:] = sorted(set(folders) - SKIPPED)
        whole = Path(place).name == "licenses"
        for name in sorted(names):
            suffix = Path(name).suffix.lower()
            # Next to a font, it is often named like that one.
            font = Path(place).name == "fonts" and suffix == ".txt"
            if (whole or font or NAME.search(name)) and suffix not in CODE:
                found.append(Path(place, name))
    return found


def texts_of(package: dict) -> list[str]:
    folder = Path(package["manifest_path"]).parent
    files = files_in(folder)
    if package["source"].startswith("git+"):
        # The crate is a folder of a repository, which has the texts at its top.
        top = next(up for up in [folder, *folder.parents] if (up / ".git").exists())
        files += [path for path in top.iterdir() if path.is_file() and NAME.search(path.name)]
        files += files_in(top / "licenses")
    texts = [path.read_text("utf-8", errors="replace").strip() for path in files]
    if any(texts):
        return [text for text in texts if text]

    words = re.split(r"[\s()/]+", package["license"] or "")
    for name, path in STANDARD.items():
        if name in words:
            holders = ", ".join(package["authors"]) or f"the authors of {package['name']}"
            return [path.read_text("utf-8").strip().replace("<holders>", holders)]
    sys.exit(f"{package['name']} {package['version']} has no license text: {package['license']}")


def main() -> None:
    # Many have the same text, but for how its lines are broken.
    used: dict[str, tuple[str, list[str]]] = {}

    def add(name: str, text: str) -> None:
        _, names = used.setdefault(" ".join(text.split()), (text, []))
        if name not in names:
            names.append(name)

    for name, path in OTHERS.items():
        add(name, path.read_text("utf-8").strip())
    listed = [f"  {name}" for name in OTHERS]
    for package in packages():
        name = f"{package['name']} {package['version']}"
        where = package["repository"] or package["source"]
        listed.append(f"  {name} ({package['license']}) {where}")
        for text in texts_of(package):
            add(name, text)

    parts = [
        "nmanga is under the Mozilla Public License 2.0. Its binaries also have parts of these in them, and\n"
        "of the Rust standard library (MIT OR Apache-2.0) https://github.com/rust-lang/rust:\n\n"
        + "\n".join(listed)
    ]
    for text, names in used.values():
        parts.append(f"For {', '.join(names)}:\n\n{text}")
    line = "\n\n" + "=" * 100 + "\n\n"
    Path(sys.argv[1]).write_text(line.join(parts) + "\n", "utf-8")
    print(f"{len(listed)} parts, {len(used)} texts")


if __name__ == "__main__":
    main()
