#!/usr/bin/env python3
"""Static check of chromium_src overrides against a patched Chromium tree.

An override compiles in place of the Chromium file of the same path and
usually #includes the original. It breaks at compile time when Chromium
renames what it relies on. Without a full build, this catches the common cases:

  * renames:  `#define Foo Foo_ChromiumImpl` (or _BraveImpl/_Unused) needs the
              token `Foo` to still occur in the original file (or its header)
  * hooks:    every BRAVE_* macro the override defines (other than include
              guards) must be placed somewhere in the patched tree's original
              file or its header
  * original: `#include <path>` of the original must exist in the tree

  check_overrides.py --overrides <dir>/brave/chromium_src --tree <patched src>
"""

import argparse
import re
import sys
from pathlib import Path

RENAME = re.compile(r'^\s*#define\s+(\w+)\s+(\w+?)(_ChromiumImpl|_BraveImpl|_Unused|_Chromium)\b', re.M)
MACRO = re.compile(r'^\s*#define\s+(BRAVE_[A-Z0-9_]+)\b', re.M)
INCLUDE_ORIG = re.compile(r'^\s*#include\s+<([^>]+)>', re.M)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--overrides', type=Path, required=True)
    ap.add_argument('--tree', type=Path, required=True)
    args = ap.parse_args()

    problems, checked = [], 0
    for ovr in sorted(args.overrides.rglob('*')):
        if not ovr.is_file():
            continue
        rel = ovr.relative_to(args.overrides).as_posix()
        text = ovr.read_text(errors='replace')
        orig = args.tree / rel
        if not orig.exists():
            problems.append(f'{rel}: original file missing from tree')
            continue
        sources = [orig]
        header = orig.with_suffix('.h')
        if header != orig and header.exists():
            sources.append(header)
        body = '\n'.join(s.read_text(errors='replace') for s in sources)

        for inc in INCLUDE_ORIG.findall(text):
            if inc.startswith(('third_party/', 'chrome/', 'components/', 'content/')) and not (args.tree / inc).exists():
                problems.append(f'{rel}: includes <{inc}>, not in tree')
        for name, target, suffix in RENAME.findall(text):
            checked += 1
            if not re.search(r'\b' + re.escape(name) + r'\b', body):
                problems.append(f'{rel}: renames {name} -> {target}{suffix}, but {name} no longer occurs in the original')
        guard = 'BRAVE_CHROMIUM_SRC_' + rel.upper().replace('/', '_').replace('.', '_') + '_'
        for macro in MACRO.findall(text):
            if macro == guard or macro.endswith('_H_'):
                continue
            checked += 1
            if not re.search(r'\b' + macro + r'\b', body):
                problems.append(f'{rel}: defines hook {macro}, but no hook patch placed it')

    print(f'{checked} renames/hooks checked, {len(problems)} problems')
    for p in problems:
        print('  ' + p)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
