#!/bin/sh
# Makes the icons of the window and of the Windows programs from `icon.svg`. This is only needed after a change
# of that file, as what it makes is in the repository.
# It needs `rsvg-convert`, `python3` and `llvm-rc`, which is in the `llvm` of Homebrew.
set -eu
cd "$(dirname "$0")/../crates/nmanga-gui/icon"
work="$(mktemp -d)"

rsvg-convert -w 512 -h 512 icon.svg -o macos.png
# Other systems want no margin around the tile.
sed 's/viewBox="0 0 1024 1024"/viewBox="100 100 824 824"/' icon.svg > "$work/whole.svg"
rsvg-convert -w 256 -h 256 "$work/whole.svg" -o icon.png
for size in 16 24 32 48 64; do
  rsvg-convert -w "$size" -h "$size" "$work/whole.svg" -o "$work/$size.png"
done
cp icon.png "$work/256.png"
# An `.ico` is a list of images, which can be PNG as they are.
python3 - "$work" << 'END'
import struct, sys
from pathlib import Path

work = Path(sys.argv[1])
images = [(size, (work / f"{size}.png").read_bytes()) for size in (16, 24, 32, 48, 64, 256)]
head, body = struct.pack("<3H", 0, 1, len(images)), b""
for size, data in images:
    # 256 is written as 0.
    at = 6 + 16 * len(images) + len(body)
    head += struct.pack("<4B2H2I", size % 256, size % 256, 0, 0, 1, 32, len(data), at)
    body += data
(work / "icon.ico").write_bytes(head + body)
END
echo '1 ICON "icon.ico"' > "$work/icon.rc"
here="$PWD"
cd "$work"
"${LLVM_RC:-llvm-rc}" /FO "$here/windows.res" icon.rc
echo "The parts are left in $work"
