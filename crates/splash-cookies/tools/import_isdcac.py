#!/usr/bin/env python3
"""Import I Still Don't Care About Cookies (ISDCAC, GPL-3.0) into splash-cookies.

    python3 -I crates/splash-cookies/tools/import_isdcac.py <isdcac-source-dir> [commit]

Reads an ISDCAC source tree (github.com/OhMyGuus/I-Still-Dont-Care-About-Cookies)
and writes crates/splash-cookies/isdcac/:

- rules.json: src/data/rules.js as JSON (site rules, the common CSS rules,
  the click handlers by number, the URLs to block), with the version and
  the commit it came from;
- common.css and the page scripts (data/js/*.js) as ISDCAC ships them;
- LICENSE.

Only reads the source tree; runs no code from it.
"""

import json
import re
import shutil
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "isdcac"


class Parser:
    """A JavaScript literal: objects, arrays, strings, numbers, regular
    expressions, true/false/null. Nothing else (that is an error)."""

    def __init__(self, text, pos=0, names=None):
        self.s, self.i, self.names = text, pos, names or {}

    def error(self, what):
        line = self.s.count("\n", 0, self.i) + 1
        raise SystemExit(f"import_isdcac: line {line}: {what}: {self.s[self.i:self.i + 60]!r}")

    def ws(self):
        while self.i < len(self.s):
            c = self.s[self.i]
            if c in " \t\r\n":
                self.i += 1
            elif self.s.startswith("//", self.i):
                end = self.s.find("\n", self.i)
                self.i = len(self.s) if end < 0 else end
            elif self.s.startswith("/*", self.i):
                self.i = self.s.index("*/", self.i) + 2
            else:
                break

    def peek(self):
        self.ws()
        return self.s[self.i] if self.i < len(self.s) else ""

    def eat(self, c):
        if self.peek() != c:
            self.error(f"expected {c!r}")
        self.i += 1

    def value(self):
        c = self.peek()
        if c == "{":
            return self.obj()
        if c == "[":
            return self.arr()
        if c in "\"'":
            out = self.string()
            # "a" + "b"
            while self.peek() == "+":
                self.i += 1
                if self.peek() not in "\"'":
                    self.error("a string after +")
                out += self.string()
            return out
        if c == "/":
            return self.regex()
        m = re.compile(r"-?\d+(\.\d+)?").match(self.s, self.i)
        if m:
            self.i = m.end()
            return float(m.group()) if m.group(1) else int(m.group())
        m = re.compile(r"[A-Za-z_$][\w$]*(\[[^\]]+\])*").match(self.s, self.i)
        if m:
            self.i = m.end()
            word = m.group()
            if word in ("true", "false", "null"):
                return {"true": True, "false": False, "null": None}[word]
            if word in self.names:
                return self.names[word]
            self.error("an expression")
        self.error("a value")

    def string(self):
        q = self.s[self.i]
        self.i += 1
        out = []
        while self.s[self.i] != q:
            c = self.s[self.i]
            if c == "\\":
                n = self.s[self.i + 1]
                self.i += 2
                if n == "u":
                    out.append(chr(int(self.s[self.i:self.i + 4], 16)))
                    self.i += 4
                else:
                    out.append({"n": "\n", "t": "\t", "r": "\r", "b": "\b", "f": "\f", "v": "\v", "0": "\0"}.get(n, n))
                continue
            out.append(c)
            self.i += 1
        self.i += 1
        return "".join(out)

    def regex(self):
        start = self.i + 1
        self.i = start
        in_class = False
        while True:
            c = self.s[self.i]
            if c == "\\":
                self.i += 2
                continue
            if c == "\n":
                self.error("an unfinished regular expression")
            if c == "[":
                in_class = True
            elif c == "]":
                in_class = False
            elif c == "/" and not in_class:
                break
            self.i += 1
        source = self.s[start:self.i]
        self.i += 1
        flags = re.compile(r"[a-z]*").match(self.s, self.i).group()
        if flags:
            self.error(f"regular expression flags {flags!r}")
        return source

    def key(self):
        c = self.peek()
        if c in "\"'":
            return self.string()
        m = re.compile(r"[A-Za-z_$][\w$]*|\d+").match(self.s, self.i)
        if not m:
            self.error("a key")
        self.i = m.end()
        return m.group()

    def obj(self):
        self.eat("{")
        out = {}
        while self.peek() != "}":
            k = self.key()
            self.eat(":")
            out[k] = self.value()
            if self.peek() == ",":
                self.i += 1
        self.i += 1
        return out

    def arr(self):
        self.eat("[")
        out = []
        while self.peek() != "]":
            out.append(self.value())
            if self.peek() == ",":
                self.i += 1
        self.i += 1
        return out



def literal(text, name):
    m = re.search(r"^const " + name + r" =", text, re.M)
    if not m:
        raise SystemExit(f"import_isdcac: {name} not found")
    return Parser(text, m.end()).value()


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    src = Path(sys.argv[1]) / "src"
    commit = sys.argv[2] if len(sys.argv) > 2 else ""
    manifest = json.loads((src / "manifest_v3.json").read_text())
    text = (src / "data" / "rules.js").read_text()
    handlers = literal(text, "commonJSHandlers")
    out = {
        "version": manifest["version"],
        "commit": commit,
        "handlers": handlers,
        "commons": literal(text, "commons"),
        "rules": literal(text, "rules"),
        "block_urls": literal(text, "blockUrls"),
    }
    names = set(handlers.values()) | {"embedsHandler", "0_defaultClickHandler"}
    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "js").mkdir(parents=True)
    (OUT / "rules.json").write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n")
    shutil.copyfile(src / "data" / "css" / "common.css", OUT / "common.css")
    for name in sorted(names):
        shutil.copyfile(src / "data" / "js" / f"{name}.js", OUT / "js" / f"{name}.js")
    shutil.copyfile(src.parent / "LICENSE", OUT / "LICENSE")
    print(f"ISDCAC {out['version']}: {len(out['rules'])} site rules -> {OUT}")


main()
