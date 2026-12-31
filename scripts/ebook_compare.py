# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy", "pillow", "websockets"]
# ///
"""Compare how `nmanga-ebook-paint` draws pages with Chrome, with an older build, and with what may break it.

    uv run scripts/ebook_compare.py pages [NAME...]        each page of ebook_compare.json, next to Chrome
    uv run scripts/ebook_compare.py breaks                 pages that end inside of something, to look at
    uv run scripts/ebook_compare.py extreme                pages that may hang, crash or need much memory
    uv run scripts/ebook_compare.py books OLD BOOK...      the text of books, next to an older `draw`

All of it ends up in target/ebook-compare. See "comparing with Chrome" in docs/dev/epub-plan.md.
"""

import argparse
import base64
import functools
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zipfile
import zlib
from concurrent.futures import ThreadPoolExecutor
from html import escape
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter
from websockets.sync.client import connect

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target/ebook-compare"
DRAW = ROOT / "target/release/examples" / ("draw.exe" if os.name == "nt" else "draw")
WIDTH, HEIGHT = 300, 160
# What `draw` uses: 300 DPI. Another one for Chrome makes one of the two look blurry when they are put side by side.
SCALE = 300 / 96
# A word that is off by more CSS pixels than this is listed.
WORD_OFF = 0.6
THREADS = 4

# Each word, but each letter of Japanese, as that is how `draw` prints them.
WORDS = r"""(async () => {
    await document.fonts.ready;
    await Promise.all([...document.images].map(i => i.decode().catch(() => 0)));
    const out = [], walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const word = /[\u3001-\u9fff\uff00-\uffef]|[^ \t\n\r\u2003\u00a0\u3000-\u9fff\uff00-\uffef]+/g;
    while (walk.nextNode()) for (const m of walk.currentNode.data.matchAll(word)) {
        const range = document.createRange();
        range.setStart(walk.currentNode, m.index);
        range.setEnd(walk.currentNode, m.index + m[0].length);
        const box = range.getClientRects()[0];
        if (box) out.push([box.x, box.y, m[0]]);
    }
    return JSON.stringify(out);
})()"""


def picture(width, height, color):
    """A PNG as a `data:` address."""

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join(b"\0" + b"".join(bytes(color(x, y)) for x in range(width)) for y in range(height))
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")
    return "data:image/png;base64," + base64.b64encode(png).decode()


# Four colors, so that a picture that is turned or mirrored is seen.
QUARTERS = picture(
    40, 20, lambda x, y: [(220, 60, 50), (50, 90, 210), (60, 170, 80), (240, 190, 40)][x // 20 + y // 10 * 2]
)
TILE = picture(12, 12, lambda x, y: (40, 90, 200) if (x < 6) == (y < 6) else (250, 220, 120))
VECTOR = (
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 10'%3E%3Crect width='10' height='10' "
    "fill='red'/%3E%3Ccircle cx='15' cy='5' r='4' fill='blue'/%3E%3C/svg%3E"
)


def write_page(path, css, body, lang="en"):
    """`QQ`, `TT` and `SV` in a page are the pictures from above."""
    for name, data in (("QQ", QUARTERS), ("TT", TILE), ("SV", VECTOR)):
        css, body = css.replace(name, f'url("{data}")'), body.replace(name, data)
    # Without the last one, Chrome on a Mac makes all letters bolder than the font says.
    base = "body{margin:0;font:16px Georgia;-webkit-font-smoothing:antialiased}"
    path.write_text(
        f'<html xmlns="http://www.w3.org/1999/xhtml" lang="{lang}" xml:lang="{lang}"><head><title>t</title>'
        f'<meta name="viewport" content="width={WIDTH}, height={HEIGHT}"/>'
        f"<style>{base} {escape(css, quote=False)}</style></head><body>{body}</body></html>",
        encoding="utf-8",
    )


def draw(program, folder, page, *options, timeout=30):
    """The words of a page and what went wrong. The pictures are in `folder`."""
    folder.mkdir(parents=True, exist_ok=True)
    done = subprocess.run([program, *options, folder, page], capture_output=True, encoding="utf-8", timeout=timeout)
    error = done.stderr.strip().split("\n")[0].split("html: ")[-1]
    return done.stdout, (error or f"exit code {done.returncode}") if done.returncode else ""


def build():
    command = ["cargo", "build", "--release", "-p", "nmanga-ebook-paint", "--example", "draw", "-j", str(THREADS)]
    subprocess.run(command, cwd=ROOT, check=True)


def find_chrome(given):
    home = Path.home() / ("AppData/Local" if os.name == "nt" else ".cache")
    found = [Path(given)] if given else sorted((home / "nmanga/chromium").glob("**/chrome-headless-shell*"))
    found = [one for one in found if one.is_file()]
    return found[-1] if found else sys.exit("No Chrome Headless Shell was found, give one with --chrome.")


def in_chrome(chrome, pages, folder):
    """The words of each page, and a picture of it in `folder`."""
    out = {}
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as home:
        # The proxy is not there, so a page cannot load anything from the network.
        options = ["--disable-gpu", "--no-first-run", "--proxy-server=127.0.0.1:9", "--remote-debugging-port=0"]
        options += ["--allow-file-access-from-files", f"--user-data-dir={home}/profile", "about:blank"]
        quiet = dict.fromkeys(("stdin", "stdout", "stderr"), subprocess.DEVNULL)
        process = subprocess.Popen([chrome, *options], env={**os.environ, "HOME": home}, **quiet)
        try:
            port, end = Path(home, "profile/DevToolsActivePort"), time.time() + 20
            while not (port.exists() and port.read_text().count("\n")):
                if time.time() > end or process.poll() is not None:
                    sys.exit("Chrome does not start.")
                time.sleep(0.1)
            number, address = port.read_text().split("\n")[:2]
            with connect(f"ws://127.0.0.1:{number}{address}", max_size=None) as socket:
                call = functools.partial(ask, socket)
                target = call("Target.createTarget", url="about:blank")["targetId"]
                call = functools.partial(
                    call, session=call("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]
                )
                size = dict(width=WIDTH, height=HEIGHT, deviceScaleFactor=SCALE, mobile=False)
                call("Emulation.setDeviceMetricsOverride", **size)
                # They take room from the text.
                call("Emulation.setScrollbarsHidden", hidden=True)
                for page in pages:
                    call("Page.navigate", url=page.as_uri())
                    ready, end = (
                        f"document.readyState == 'complete' && location.href == {page.as_uri()!r}",
                        time.time() + 20,
                    )
                    while not call("Runtime.evaluate", expression=ready)["result"].get("value"):
                        if time.time() > end:
                            sys.exit(f"Chrome does not open {page}.")
                        time.sleep(0.01)
                    words = call("Runtime.evaluate", expression=WORDS, awaitPromise=True, returnByValue=True)
                    out[page.stem] = json.loads(words["result"]["value"])
                    image = call("Page.captureScreenshot", format="png")["data"]
                    (folder / f"{page.stem}.png").write_bytes(base64.b64decode(image))
        finally:
            process.terminate()
            process.wait(10)
    return out


def ask(socket, method, session=None, **params):
    ask.number = number = getattr(ask, "number", 0) + 1
    message = dict(id=number, method=method, params=params)
    socket.send(json.dumps(message | ({"sessionId": session} if session else {})))
    while True:
        answer = json.loads(socket.recv(timeout=20))
        if answer.get("id") == number:
            return answer["result"] if "result" in answer else sys.exit(f"{method}: {answer['error']}")


def words_off(text, chrome):
    """The words that are somewhere else than in Chrome, or not there at all."""
    ours = [line.split("\t", 5) for line in text.split("\n") if line]
    ours = [(float(x), float(y), word.lower()) for _, x, y, _, _, word in ours]
    off = []
    for x, y, word in chrome:
        # `draw` leaves out a soft hyphen that is not used.
        word = word.replace("\xad", "")
        same = [one for one in ours if one[2] == word.lower()]
        if not same:
            off.append(f"no {word[:12]!r}")
            continue
        near = min(same, key=lambda one: abs(one[0] - x) + abs(one[1] - y))
        ours.remove(near)
        if max(abs(near[0] - x), abs(near[1] - y)) > WORD_OFF:
            off.append(f"{word[:12]} {near[0] - x:+.1f},{near[1] - y:+.1f}")
    return off


def size_off(*paths):
    """What is wrong with the sizes of the images, if they are not the same as the first."""
    expected = Image.open(paths[0]).size
    for path in paths[1:]:
        found = Image.open(path).size
        if found != expected:
            return f"size {found[0]}x{found[1]}, Chrome {expected[0]}x{expected[1]}"
    return None


def pixels_off(*paths):
    """How many CSS pixels are clearly not the same. The sides of letters never are, so both are blurred first."""
    images = [Image.open(path).convert("RGB").resize((WIDTH, HEIGHT), Image.BOX) for path in paths]
    a, b = (np.asarray(image.filter(ImageFilter.BoxBlur(1))).astype(int) for image in images)
    return int((abs(a - b).max(axis=2) > 40).sum())


def side_by_side(names, folder, number):
    width, height = round(WIDTH * SCALE), round(HEIGHT * SCALE)
    sheet = Image.new("RGB", (2 * width + 10, len(names) * (height + 40)), "#999")
    write = ImageDraw.Draw(sheet)
    for row, name in enumerate(names):
        sizes = []
        for side in ("chrome", "ours"):
            path = folder / side / f"{name}.png"
            sizes.append(Image.open(path).size if path.exists() else None)
        note = ""
        if sizes[0] and sizes[1] and sizes[0] != sizes[1]:
            note = f" (Chrome {sizes[0][0]}x{sizes[0][1]}, ours {sizes[1][0]}x{sizes[1][1]})"
        write.text(
            (6, row * (height + 40) + 8),
            f"{name}: Chrome on the left, ours on the right{note}",
            fill="black",
            font_size=22,
        )
        for column, side in enumerate(("chrome", "ours")):
            path = folder / side / f"{name}.png"
            if path.exists():
                image = Image.open(path).convert("RGB")
                # A wrong size stays visible: smaller images are not scaled up, larger ones only fit.
                if image.width > width or image.height > height:
                    image.thumbnail((width, height))
                sheet.paste(image, (column * (width + 10), row * (height + 40) + 40))
    sheet.save(folder / f"side-{number}.png")


def pages(args):
    cases = json.loads(Path(__file__).with_suffix(".json").read_text(encoding="utf-8"))
    cases = [one for one in cases if not args.names or one["name"].startswith(tuple(args.names))]
    if not cases:
        sys.exit("No page has such a name.")
    chrome, folder = find_chrome(args.chrome), OUT / "pages"
    shutil.rmtree(folder, ignore_errors=True)
    for name in ("page", "chrome", "ours"):
        (folder / name).mkdir(parents=True)
    paths = [folder / "page" / f"{one['name']}.xhtml" for one in cases]
    for path, one in zip(paths, cases):
        write_page(path, one["css"], one["body"], one.get("lang", "en"))
    build()
    theirs = in_chrome(chrome, paths, folder / "chrome")

    def compare(path):
        try:
            text, error = draw(DRAW, folder / "ours", path)
        except subprocess.TimeoutExpired:
            text, error = "", "HANGS"
        if error:
            return path.stem, float("inf"), [error]
        chrome = folder / "chrome" / f"{path.stem}.png"
        ours = folder / "ours" / f"{path.stem}.png"
        off = words_off(text, theirs[path.stem])
        size = size_off(chrome, ours)
        if size:
            off.insert(0, size)
        pixels = pixels_off(chrome, ours)
        return path.stem, pixels, off

    with ThreadPoolExecutor(THREADS) as pool:
        found = sorted(pool.map(compare, paths), key=lambda one: (-one[1], -len(one[2])))
    lines = [f"{'page':16}{'pixels':>8}{'words':>7}  the first words that are off, or why it is not drawn"]
    for name, pixels, off in found:
        failed = pixels == float("inf")
        count, words = ("-", "-") if failed else (pixels, len(off))
        lines.append(f"{name:16}{count:>8}{words:>7}  {'; '.join(off[:3])}")
    same = sum(pixels <= 60 and not off for _, pixels, off in found)
    lines.append(f"{len(found)} pages, {same} the same, {sum(one[1] == float('inf') for one in found)} not drawn")
    print("\n".join(lines))
    (folder / "result.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")
    names = [name for name, *_ in found]
    for start in range(0, len(names), 8):
        side_by_side(names[start : start + 8], folder, f"{start // 8:02}")
    print(f"Pictures, the worst first: {folder}/side-*.png")


def break_pages():
    text = (
        "<p>" + "The international communication of extraordinary circumstances requires understanding. " * 2 + "</p>"
    )
    japanese = "縦書きの文章がここにあります。長い文が続いていきます。円の周りを回ります。"
    vertical = "writing-mode:vertical-rl;background:#cde;font-family:'Hiragino Mincho ProN'"
    box = ".x{border:4px solid #333;border-radius:30px;background:#cde;padding:16px;margin:14px;"
    boxes = f"<p>start</p><div class='x'>{text * 9}</div>"
    lines = "The international communication of extraordinary circumstances. " * 5
    rule = ".x{columns:2;column-rule:2px solid red} "
    return {
        "background": (box + "background:QQ 0 0/90px} .x p{background:#fff}", boxes),
        "border-image": (".x{border:12px solid;border-image:TT 4 round;padding:9px;margin:14px}", boxes),
        "border-image-clone": (
            ".x{border:12px solid;border-image:TT 4 round;padding:9px;margin:14px;box-decoration-break:clone}",
            boxes,
        ),
        "clone": (box + "box-decoration-break:clone}", boxes),
        "inset": (".x{box-shadow:inset 0 0 0 6px red;margin:14px;padding:10px}", boxes),
        "outline": (".x{outline:4px solid red;margin:14px}", boxes),
        "overflow": (".x{overflow:hidden;border-radius:40px;background:#cde}", boxes),
        "shadow": (box + "box-shadow:8px 8px 6px #000}", boxes),
        "aspect-ratio": (".a{aspect-ratio:1;background:#cde;width:70%}", text * 4 + "<div class='a'>a</div>" + text),
        "block-in-inline": (
            "em{background:#fec;border:2px solid red}",
            text * 4 + f"<em>{lines}<div>{lines * 2}</div>{lines}</em>",
        ),
        "container": (
            ".x{container-type:inline-size} @container (max-width:300px){p{color:red}}",
            f"<div class='x'>{text * 9}</div>",
        ),
        "headings": (
            "p{hyphens:auto;text-align:justify} h2{text-wrap:balance}",
            (text * 2 + f"<h2>{lines[:90]}</h2>") * 3,
        ),
        "initial-letter": ("p::first-letter{initial-letter:4;color:blue}", text * 8),
        "relative": ("b{position:relative;top:8px;background:#fc8}", text * 5 + f"<p>{lines}<b>{lines}</b></p>"),
        "shape": (
            "i{float:left;width:120px;height:120px;border-radius:50%;background:#fc8;shape-outside:circle()}",
            text * 5 + f"<p><i></i>{lines * 2}</p>",
        ),
        "vertical": (f".v{{height:200px;{vertical}}}", text * 4 + f"<div class='v'>{japanese}</div>" + text * 3),
        "vertical-tall": (f".v{{height:900px;{vertical}}}", text * 2 + f"<div class='v'>{japanese * 3}</div>" + text),
        "vertical-wide": (f".v{{height:120px;{vertical}}}", text + f"<div class='v'>{japanese * 8}</div>" + text),
        "vertical-clone": (
            "html{writing-mode:vertical-rl} " + box + "box-decoration-break:clone}",
            boxes,
        ),
        "columns": (rule, text * 3 + f"<div class='x'>{text * 14}</div>" + text * 3),
        "columns-box": (
            rule + ".x{border:6px solid blue;padding:9px;background:#eee;margin:9px} h3{column-span:all;background:#dde}",
            f"{text}<div class='x'>{text * 5}<h3>Title</h3>{text * 7}</div>{text}",
        ),
        "columns-fill": (rule + ".x{column-fill:auto}", f"{text}<div class='x'>{text * 9}</div>{text}"),
        "columns-many": (rule, f"<h3>Title</h3><div class='x'>{text * 3}</div>" * 5),
        "columns-image": (
            rule + "img{width:100%;height:150px;display:block}",
            f"{text * 3}<div class='x'>{(text + '<img src="QQ" alt=""/>') * 6}</div>",
        ),
        "columns-vertical": (f"html{{{vertical}}}" + rule, f"<div class='x'>{f'<p>{japanese * 3}</p>' * 6}</div>"),
        "vertical-novel": (
            f"html{{{vertical}}} .x{{background:QQ no-repeat #eee;box-shadow:8px 0 red;border-radius:20px;margin:9px}}",
            f"<div class='x'>{f'<p>{japanese * 3}</p>' * 6}</div>",
        ),
    }


def breaks(_):
    folder, size, shown = OUT / "breaks", (300, 420), 3
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    build()
    cases = break_pages()
    across, down = shown * (size[0] + 5) + 10, size[1] + 25
    sheet = Image.new("RGB", (3 * across, -(-len(cases) // 3) * down), "#999")
    write = ImageDraw.Draw(sheet)
    for index, (name, (css, body)) in enumerate(cases.items()):
        page = folder / f"{name}.xhtml"
        write_page(page, css, body)
        _, error = draw(DRAW, folder, page, "--flow", "1000x1400")
        images = sorted(folder.glob(f"{name}-[0-9]*.png"))
        print(f"{name:16} {error or f'{len(images)} pages'}")
        x, y = index % 3 * across, index // 3 * down
        write.text((x + 5, y + 3), f"{name}, {len(images)} pages", fill="black", font_size=16)
        for column, image in enumerate(images[:shown]):
            sheet.paste(Image.open(image).convert("RGB").resize(size), (x + column * (size[0] + 5), y + 23))
    sheet.save(folder / "sheet.png")
    print(f"To look at: {folder}/sheet.png")


def extreme_pages():
    text = "The international communication of extraordinary circumstances requires considerable understanding. "
    many = lambda count, one, by=",": by.join([one] * count)
    points = ",".join(f"{i % 100}% {i * 7 % 100}%" for i in range(5000))
    floating = "i{float:left;width:99px;height:99px;shape-outside:"
    box = "div{height:9px;"
    return {
        "shadow-blur": (box + "box-shadow:0 0 1e6px red}", "<div></div>"),
        "shadow-spread": (box + "box-shadow:0 0 0 1e9px red}", "<div></div>"),
        "shadow-inset": (box + "box-shadow:inset 0 0 99999px 99999px red}", "<div></div>"),
        "shadow-many": (box + f"box-shadow:{many(200, '1px 1px 30px red')}}}", "<div></div>"),
        "text-shadow-blur": ("p{text-shadow:0 0 1e6px red}", "<p>x</p>"),
        "text-shadow-many": (f"p{{text-shadow:{many(200, '1px 1px 9px red')}}}", f"<p>{text}</p>"),
        "stroke": ("p{-webkit-text-stroke:1e6px red}", "<p>x</p>"),
        "tile-tiny": ("div{background:TT 0 0/.01px;height:150px}", "<div></div>"),
        "tile-zero": ("div{background:TT 0 0/0;height:150px}", "<div></div>"),
        "border-image-tiny": ("div{border:9px solid;border-image:TT 4/.01px repeat;height:90px}", "<div></div>"),
        "border-image-many": ("div{border:9px solid;border-image:TT 4/.5px round;height:90px}", "<div></div>"),
        "border-image-huge": ("div{border:9px solid;border-image:TT 1e9 fill/1e9px/1e9px;height:9px}", "<div></div>"),
        "border-image-thin": ("div{border:9px solid;border-image:TT .01 fill/1e-9px repeat;height:9px}", "<div></div>"),
        "radius": (
            "div{overflow:hidden;border-radius:1e9px;height:9px}",
            many(60, "<div>", "") + "x" + many(60, "</div>", ""),
        ),
        "columns-many": ("div{columns:1000000000;column-gap:0}", f"<div>{text}</div>"),
        "columns-low": ("div{columns:9;height:.001px}", f"<div>{text * 9}</div>"),
        "columns-narrow": ("div{columns:.001px;column-gap:1e9px}", f"<div>{text * 9}</div>"),
        "columns-empty": ("div{columns:2} i{display:block;height:1e9px;background:red}", "<div><i></i></div>"),
        "columns-low-empty": (
            "div{columns:2;height:1px} i{display:block;height:1e9px;background:red}",
            "<div><i></i></div>",
        ),
        "columns-long": ("div{columns:3} p{break-inside:avoid}", f"<div>{f'<p>{text}</p>' * 1500}</div>"),
        "columns-in-columns": ("div{columns:2}", f"<div>{text}<div>{text}</div></div>"),
        "tab-in-code": ("", "<pre>fn main() {\n\tlet a = 1;\t\t\t// a comment at the end that is long\n}</pre>"),
        "tab-1000": ("pre{tab-size:1000}", "<pre>a\tb</pre>"),
        "tab-huge": ("pre{tab-size:1e9}", "<pre>a\tb</pre>"),
        "tab-zero": ("pre{tab-size:0}", "<pre>a\tb</pre>"),
        "polygon": (floating + f"polygon({points})}}", f"<p><i></i>{text}</p>"),
        "shape-margin": (floating + "circle();shape-margin:1e9px}", f"<p><i></i>{text}</p>"),
        "nesting-deep": ("p{" * 300 + "color:red" + "}" * 300, "<p>x</p>"),
        "nesting-lists": (many(10, "p") + "{" + (many(10, "&") + "{") * 9 + "color:red" + "}" * 10, "<p>x</p>"),
        "is-deep": (":is(" * 300 + "p" + ")" * 300 + "{color:red}", "<p>x</p>"),
        "has-many": (
            ":has(b) :has(i) p:has(~ p){color:red}",
            "<div>" * 30 + "<p>x<b></b><i></i></p>" * 1500 + "</div>" * 30,
        ),
        "nth-of": ("p:nth-child(even of :nth-child(even of :nth-last-child(odd))){color:red}", "<p>x</p>" * 2000),
        "nth-huge": ("p:nth-child(2147483647n + 2147483647){color:red}", "<p>x</p>"),
        "supports-deep": ("@supports " + "(" * 500 + "color:red" + ")" * 500 + "{p{color:red}}", "<p>x</p>"),
        "container-loop": (
            "div{container-type:inline-size;width:50%} @container (min-width:100px){div{width:20%}} "
            "@container (max-width:99px){div{width:90%}}",
            "<div>" * 30 + "x" + "</div>" * 30,
        ),
        "hyphens-long": ("p{hyphens:auto;width:80px}", "<p>" + "extraordinary" * 3000 + "</p>"),
        "balance-long": ("p{text-wrap:balance}", f"<p>{text * 200}</p>"),
        "content-many": ("p::before{content:" + "TT " * 3000 + "}", "<p>x</p>"),
        "block-in-inline": ("b{border:1px solid}", "<b>x<div>" * 40 + "y" + "</div></b>" * 40),
        "clone": ("p{width:20px} span{padding:0 40px;box-decoration-break:clone}", f"<p><span>{text}</span></p>"),
    }


def extreme(args):
    folder = OUT / "extreme"
    folder.mkdir(parents=True, exist_ok=True)
    build()

    def one(case):
        name, (css, body) = case
        write_page(folder / f"{name}.xhtml", css, body)
        start = time.time()
        try:
            _, error = draw(DRAW, folder, folder / f"{name}.xhtml", timeout=args.seconds)
        except subprocess.TimeoutExpired:
            return "HANGS", name, ""
        # `draw` ends with 1 if it says why, and a panic or a signal is anything else.
        crashed = "panicked" in error or "exit code" in error
        return (
            "CRASHES" if crashed else "refused" if error else "drawn",
            name,
            f"{time.time() - start:.1f} s {error[:110]}",
        )

    with ThreadPoolExecutor(3) as pool:
        found = sorted(pool.map(one, extreme_pages().items()))
    print("\n".join(f"{how:8} {name:18} {more}" for how, name, more in found))
    sys.exit(any(how.isupper() for how, *_ in found))


def books(args):
    folder = OUT / "books"
    shutil.rmtree(folder, ignore_errors=True)
    build()
    old = Path(args.old).resolve()
    for number, book in enumerate(args.books):
        inside = folder / f"{number}"
        with zipfile.ZipFile(book) as file:
            file.extractall(inside)
        documents = sorted(one for one in inside.rglob("*") if re.fullmatch(r"\.x?html?", one.suffix))[:: args.every]

        def compare(item):
            index, page = item
            words, images, failed = [], [], []
            for side, program in (("old", old), ("new", DRAW)):
                to = folder / f"{number}-{side}" / f"{index}"
                try:
                    text, error = draw(program, to, page, "--flow", "700x1000", timeout=60)
                except subprocess.TimeoutExpired:
                    text, error = "", "HANGS"
                words.append(set(text.split("\n")))
                images.append({one.name: one.read_bytes() for one in to.glob("*.png")})
                failed.append(error)
            changed = [
                name for name in images[0].keys() | images[1].keys() if images[0].get(name) != images[1].get(name)
            ]
            if not changed:
                for side in ("old", "new"):
                    shutil.rmtree(folder / f"{number}-{side}" / f"{index}")
            return page, len(words[0] ^ words[1]), len(images[1]), len(changed), failed

        with ThreadPoolExecutor(THREADS) as pool:
            found = list(pool.map(compare, enumerate(documents)))
        lines, count, changed = (sum(one[i] for one in found) for i in (1, 2, 3))
        refused = sum(bool(one[4][1]) for one in found)
        print(
            f"{Path(book).name[:50]}: {count} pages, {changed} look different, {lines} words moved, {refused} not drawn"
        )
        for page, _, _, _, (before, after) in found:
            if before != after:
                print(f"  {page.relative_to(inside)}: {before or 'drawn'} -> {after or 'drawn'}")
        shutil.rmtree(inside)
    print(f"Pages that look different: {folder}/<book>-old and -new")


parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
commands = parser.add_subparsers(required=True)
one = commands.add_parser("pages")
one.add_argument("names", nargs="*", metavar="NAME", help="only pages whose name starts like this")
one.add_argument("--chrome", help="Chrome Headless Shell, else the one that nmanga downloaded before 0.3.0")
one.set_defaults(run=pages)
commands.add_parser("breaks").set_defaults(run=breaks)
one = commands.add_parser("extreme")
one.add_argument("--seconds", type=float, default=10, help="after this long, a page hangs")
one.set_defaults(run=extreme)
one = commands.add_parser("books")
one.add_argument("old", help="a copy of target/release/examples/draw from before the change")
one.add_argument("books", nargs="+", metavar="BOOK")
one.add_argument("--every", type=int, default=1, metavar="N", help="only each Nth document")
one.set_defaults(run=books)
args = parser.parse_args()
args.run(args)
