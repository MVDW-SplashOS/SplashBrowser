#!/usr/bin/env python3
"""Converts uBlock Origin's scriptlets into adblock-rust resources (JSON).

uBO's scriptlets are ES modules (src/js/resources/*.js) that register
functions with `registerScriptlet(fn, {name, aliases, dependencies, ...})` or
`builtinScriptlets.push({name, fn, ...})`. adblock-rust wants a list of
`Resource {name, aliases, kind, content (base64), dependencies, permission}`.
Brave converts them by importing the modules in Node; this does the same
without a JS runtime: it extracts each named function's source text with a
small JS-aware scanner (strings, template literals, comments, regex literals).
Chromium compiles every extracted scriptlet in the spike's test run, which
catches any extraction mistake.

  ubo_resources.py <uBlock checkout> <out.json>
"""

import base64
import json
import re
import sys
from pathlib import Path

TRUSTED = 1  # PermissionMask bit for uBO's requiresTrust scriptlets
REGEX_PRECEDERS = set('(,=:[!&|?{};+-*%<>~^') | {''}
REGEX_KEYWORDS = {'return', 'typeof', 'case', 'do', 'else', 'in', 'of', 'new', 'delete', 'void', 'throw', 'instanceof', 'yield', 'await'}


def skip_balanced(src, i):
    """src[i] is an opening bracket; returns the index just past its match."""
    depth, last = 0, ''
    n = len(src)
    while i < n:
        c = src[i]
        if c in '\'"':
            j = i + 1
            while src[j] != c:
                j += 2 if src[j] == '\\' else 1
            i, last = j + 1, 'x'
            continue
        if c == '`':
            i = skip_template(src, i)
            last = 'x'
            continue
        if src.startswith('//', i):
            i = src.index('\n', i)
            continue
        if src.startswith('/*', i):
            i = src.index('*/', i) + 2
            continue
        if c == '/':
            word = re.search(r'([A-Za-z_$][\w$]*)\s*$', src[max(0, i - 20):i])
            if last in REGEX_PRECEDERS or (word and word.group(1) in REGEX_KEYWORDS and last == 'w'):
                i = skip_regex(src, i)
                last = 'x'
                continue
        if c in '([{':
            depth += 1
        elif c in ')]}':
            depth -= 1
            if depth == 0:
                return i + 1
        if not c.isspace():
            last = 'w' if (c.isalnum() or c in '_$') else c
        i += 1
    raise ValueError('unbalanced')


def skip_template(src, i):
    j = i + 1
    while src[j] != '`':
        if src[j] == '\\':
            j += 2
        elif src.startswith('${', j):
            j = skip_balanced(src, j + 1)
        else:
            j += 1
    return j + 1


def skip_regex(src, i):
    j, in_class = i + 1, False
    while True:
        c = src[j]
        if c == '\\':
            j += 2
            continue
        if c == '[':
            in_class = True
        elif c == ']':
            in_class = False
        elif c == '/' and not in_class:
            break
        elif c == '\n':
            raise ValueError(f'regex literal runs past end of line at {i}')
        j += 1
    j += 1
    while j < len(src) and src[j].isalpha():
        j += 1
    return j


def functions(src):
    """name -> source of every top-level `function name(...) {...}` and
    `class Name {...}` (uBO exposes a few classes as scriptlet dependencies)."""
    out = {}
    for m in re.finditer(r'^(?:export\s+)?class\s+([A-Za-z_$][\w$]*)[^{]*\{', src, re.M):
        start = src.index('class', m.start())
        out[m.group(1)] = src[start:skip_balanced(src, m.end() - 1)]
    for m in re.finditer(r'^(?:export\s+)?(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)\s*\(', src, re.M):
        start = src.index('function', m.start()) if 'async' not in m.group(0) else src.index('async', m.start())
        params_end = skip_balanced(src, m.end() - 1)
        body = src.index('{', params_end)
        out[m.group(1)] = src[start:skip_balanced(src, body)]
    return out


def detail_objects(src):
    """(fn identifier or None, object literal text) for each registration."""
    for m in re.finditer(r'registerScriptlet\(\s*([A-Za-z_$][\w$]*)\s*,\s*\{', src):
        yield m.group(1), src[m.end() - 1:skip_balanced(src, m.end() - 1)]
    for m in re.finditer(r'builtinScriptlets\.push\(\s*\{', src):
        yield None, src[m.end() - 1:skip_balanced(src, m.end() - 1)]


def field(obj, key):
    m = re.search(r'\b' + key + r'\s*:\s*', obj)
    if not m:
        return None
    rest = obj[m.end():]
    if rest[0] in '\'"':
        return rest[1:rest.index(rest[0], 1)]
    if rest[0] == '[':
        inner = rest[1:skip_balanced(rest, 0) - 1]
        return [s.strip().strip('\'"') for s in inner.split(',') if s.strip()]
    return re.match(r'[\w$]+', rest).group(0)


def main():
    ubo, out = Path(sys.argv[1]), Path(sys.argv[2])
    sources = {p: p.read_text() for p in sorted((ubo / 'src/js/resources').glob('*.js'))}
    fns = {}
    for src in sources.values():
        fns.update(functions(src))
    # Code the scriptlet modules import from uBO's main code base.
    imported = {(ubo / 'src/js' / m).resolve() for src in sources.values()
                for m in re.findall(r"from '\.\./([\w./-]+\.js)'", src)}
    for path in sorted(imported):
        for name, text in functions(path.read_text()).items():
            fns.setdefault(name, text)
    regs = []
    for src in sources.values():
        for ident, obj in detail_objects(src):
            regs.append((ident or field(obj, 'fn'), obj))
    name_of = {ident: field(obj, 'name') for ident, obj in regs}

    resources, isolated = [], []
    for ident, obj in regs:
        name = field(obj, 'name')
        if ident not in fns:
            sys.exit(f'{name}: function {ident} not found')
        deps = [name_of.get(d, d) for d in (field(obj, 'dependencies') or [])]
        if field(obj, 'world') == 'ISOLATED':
            isolated.append(name)
        res = {
            'name': name,
            'aliases': field(obj, 'aliases') or [],
            'kind': {'mime': 'fn/javascript' if name.endswith('.fn') else 'application/javascript'},
            'content': base64.b64encode(fns[ident].encode()).decode(),
        }
        if deps:
            res['dependencies'] = deps
        if field(obj, 'requiresTrust') == 'true':
            res['permission'] = TRUSTED
        resources.append(res)
    missing = {d for r in resources for d in r.get('dependencies', [])} - {r['name'] for r in resources}
    if missing:
        sys.exit(f'unresolved dependencies: {sorted(missing)}')
    out.write_text(json.dumps(resources))
    trusted = sum(1 for r in resources if r.get('permission'))
    print(f'{len(resources)} scriptlets ({sum(not r["name"].endswith(".fn") for r in resources)} injectable, '
          f'{trusted} trusted, {len(isolated)} isolated-world) from {len(sources)} files')


if __name__ == '__main__':
    main()
