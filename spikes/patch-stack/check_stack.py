#!/usr/bin/env python3
"""Checks how patch stacks apply to a Chromium tree.

Applies CEF's patch series the way CEF does (git apply -p0 --ignore-whitespace,
strict, per patch.cfg) and ungoogled-chromium's series the way ungoogled does
(GNU patch -p1 --ignore-whitespace, default fuzz), in a chosen order, and
reports for every patch: clean, offset, fuzz or failed (with failed hunks).
Failed hunks are applied partially (--reject) and the run continues, like a
human rebasing would, so later patches still get checked.

  check_stack.py --src <tree> --work <dir> --cef <cef checkout> \
      --ungoogled <ungoogled checkout> --order cef,ungoogled [--json out.json]

<tree> only needs the files the patches touch (see --list-files).
"""

import argparse
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path


def diff_files(text, strip):
    """Existing files a unified diff modifies (src-relative after strip)."""
    files, old = [], None
    for line in text.splitlines():
        if line.startswith('--- '):
            old = line[4:].split('\t')[0].strip()
        elif line.startswith('+++ ') and old is not None:
            new = line[4:].split('\t')[0].strip()
            path = new if old == '/dev/null' else old
            if path != '/dev/null':
                files.append(path.split('/', strip)[-1] if strip else path)
            old = None
    return files


def cef_series(cef):
    scope = {}
    exec((cef / 'patch' / 'patch.cfg').read_text(), scope)
    out = []
    for p in scope['patches']:
        path = cef / 'patch' / 'patches' / (p['name'] + '.patch')
        prefix = p.get('path', '')
        files = [f'{prefix}/{f}' if prefix else f for f in diff_files(path.read_text(errors='replace'), 0)]
        out.append({'set': 'cef', 'name': p['name'], 'file': path, 'dir': prefix,
                    'condition': p.get('condition'), 'files': files})
    return out


def ungoogled_series(ug):
    out = []
    for name in (ug / 'patches' / 'series').read_text().splitlines():
        name = name.strip()
        if not name or name.startswith('#'):
            continue
        path = ug / 'patches' / name
        out.append({'set': 'ungoogled', 'name': name, 'file': path,
                    'files': diff_files(path.read_text(errors='replace'), 1)})
    return out


def extra_series(name, directory):
    """A patch set of git-style (a/ b/) patches listed in <directory>/series."""
    out = []
    for line in (directory / 'series').read_text().splitlines():
        line = line.strip()
        if line and not line.startswith('#'):
            path = directory / line
            out.append({'set': name, 'name': line, 'file': path,
                        'files': diff_files(path.read_text(errors='replace'), 1)})
    return out


def apply_git_p1(patch, tree, rejects):
    """Strict git apply -p1 (how Brave applies its patches)."""
    base = ['git', 'apply', '-p1']
    check = subprocess.run(base + ['--check', str(patch['file'])], cwd=tree, capture_output=True, text=True)
    if check.returncode == 0:
        subprocess.run(base + [str(patch['file'])], cwd=tree, check=True, capture_output=True)
        return {'result': 'clean'}
    res = subprocess.run(base + ['--reject', str(patch['file'])], cwd=tree, capture_output=True, text=True)
    failed = re.findall(r'^Rejected hunk #\d+\.', res.stderr, re.M)
    missing = re.findall(r'^error: (\S+): No such file or directory', res.stderr, re.M)
    collect_rejects(tree, rejects, patch['name'])
    files = sorted(set(re.findall(r'^Applying patch (\S+) with \d+ reject', res.stderr, re.M)) | set(missing))
    return {'result': 'failed', 'failed_hunks': len(failed) + len(missing), 'files': files,
            'detail': res.stderr.strip().splitlines()[-1] if res.stderr.strip() else ''}


def apply_cef(patch, tree, rejects):
    if patch.get('condition'):
        return {'result': 'skipped', 'detail': f"condition {patch['condition']}"}
    workdir = tree / patch['dir'] if patch['dir'] else tree
    if not workdir.is_dir():
        return {'result': 'skipped', 'detail': f"{patch['dir']} not in tree"}
    base = ['git', 'apply', '-p0', '--ignore-whitespace']
    check = subprocess.run(base + ['--check', str(patch['file'])], cwd=workdir, capture_output=True, text=True)
    if check.returncode == 0:
        subprocess.run(base + [str(patch['file'])], cwd=workdir, check=True, capture_output=True)
        return {'result': 'clean'}
    # Apply what applies, keep rejects (git apply --reject writes *.rej).
    res = subprocess.run(base + ['--reject', str(patch['file'])], cwd=workdir, capture_output=True, text=True)
    failed = re.findall(r'^Rejected hunk #\d+\.', res.stderr, re.M)
    missing = re.findall(r'^error: (\S+): No such file or directory', res.stderr, re.M)
    collect_rejects(workdir, rejects, patch['name'])
    files = sorted(set(re.findall(r'^Applying patch (\S+) with \d+ reject', res.stderr, re.M)) | set(missing))
    return {'result': 'failed', 'failed_hunks': len(failed) + len(missing), 'files': files,
            'detail': res.stderr.strip().splitlines()[-1] if res.stderr.strip() else ''}


def apply_ungoogled(patch, tree, rejects):
    cmd = ['patch', '-p1', '--ignore-whitespace', '--forward', '--no-backup-if-mismatch',
           '-i', str(patch['file'])]
    dry = subprocess.run(cmd + ['--dry-run'], cwd=tree, capture_output=True, text=True)
    # Clean patches discard nothing; failing ones keep *.rej next to the file
    # (collected by the caller) while their good hunks are applied.
    res = subprocess.run(cmd if dry.returncode else cmd + ['-r', '-'], cwd=tree, capture_output=True, text=True)
    out = res.stdout
    if res.returncode != 0:
        failed = re.findall(r'^Hunk #\d+ FAILED', out, re.M)
        files = sorted(set(re.findall(r'^\d+ out of \d+ hunks? FAILED -- saving rejects to file (\S+)\.rej', out, re.M)))
        missing = re.findall(r"^can't find file to patch", out, re.M)
        return {'result': 'failed', 'failed_hunks': len(failed) + len(missing),
                'files': files, 'detail': out.strip().splitlines()[-1] if out.strip() else res.stderr.strip()}
    if 'with fuzz' in out:
        return {'result': 'fuzz', 'detail': '; '.join(re.findall(r'^Hunk #\d+ succeeded at .*with fuzz.*$', out, re.M))}
    if re.search(r'^Hunk #\d+ succeeded at \d+ \(offset', out, re.M):
        return {'result': 'offset'}
    return {'result': 'clean'}


def collect_rejects(root, rejects, name):
    for rej in root.rglob('*.rej'):
        dest = rejects / name.replace('/', '_') / rej.relative_to(root)
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(rej), dest)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--src', type=Path)
    ap.add_argument('--work', type=Path)
    ap.add_argument('--cef', type=Path, required=True)
    ap.add_argument('--ungoogled', type=Path, required=True)
    ap.add_argument('--order', default='cef,ungoogled')
    ap.add_argument('--json', type=Path)
    ap.add_argument('--extra', action='append', default=[], metavar='NAME=DIR',
                    help='extra patch set (git -p1 patches listed in DIR/series); use NAME in --order')
    ap.add_argument('--drop', action='append', default=[], metavar='PATCH',
                    help='leave this patch (series name, any set) out')
    ap.add_argument('--list-files', action='store_true', help='print files the patches modify and exit')
    args = ap.parse_args()
    # The patch tools run inside the tree: every path must be absolute.
    for name in ('src', 'work', 'cef', 'ungoogled', 'json'):
        if getattr(args, name) is not None:
            setattr(args, name, getattr(args, name).resolve())

    sets = {'cef': cef_series(args.cef), 'ungoogled': ungoogled_series(args.ungoogled)}
    for spec in args.extra:
        name, directory = spec.split('=', 1)
        sets[name] = extra_series(name, Path(directory).resolve())
    sets = {k: [p for p in v if p['name'] not in args.drop] for k, v in sets.items()}
    if args.list_files:
        print('\n'.join(sorted({f for s in sets.values() for p in s for f in p['files']})))
        return 0

    tree = args.work / 'tree'
    rejects = args.work / 'rejects'
    shutil.rmtree(args.work, ignore_errors=True)
    shutil.copytree(args.src, tree, symlinks=True)
    rejects.mkdir(parents=True)

    results = []
    for set_name in args.order.split(','):
        for patch in sets[set_name]:
            apply = {'cef': apply_cef, 'ungoogled': apply_ungoogled}.get(set_name, apply_git_p1)
            r = apply(patch, tree, rejects)
            if set_name == 'ungoogled':
                collect_rejects(tree, rejects, patch['name'])
            results.append({'set': set_name, 'name': patch['name'], 'touches': patch['files'], **r})

    summary = {}
    for r in results:
        summary.setdefault(r['set'], {}).setdefault(r['result'], 0)
        summary[r['set']][r['result']] += 1
    print(f'order {args.order}:')
    for set_name, counts in summary.items():
        print(f'  {set_name}: ' + ', '.join(f'{k} {v}' for k, v in sorted(counts.items())))
    for r in results:
        if r['result'] in ('failed', 'fuzz'):
            extra = f" ({r.get('failed_hunks')} hunks: {', '.join(r.get('files', []))})" if r['result'] == 'failed' else ''
            print(f"  {r['result'].upper():6} {r['set']}/{r['name']}{extra}")
    if args.json:
        args.json.write_text(json.dumps(results, indent=1, default=str))
    return 0


if __name__ == '__main__':
    sys.exit(main())
