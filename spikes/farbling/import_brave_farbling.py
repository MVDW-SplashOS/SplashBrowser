#!/usr/bin/env python3
"""Vendors Brave's fingerprint randomisation ("farbling") from brave-core.

Output layout (relative to --out, which maps to the Chromium src root):
  brave/...                    Brave's own files (new files, never conflict)
  brave/chromium_src/...       Brave's override files, compiled in place of
                               the Chromium file of the same path (see
                               splash glue: -iquote + cc_wrapper redirect)
  patches/brave/series         hook patches into Chromium (git apply -p1)
  patches/brave/*.patch
  brave/README.chromium        brave-core revision + what was imported

Files are copied verbatim except for one deterministic rewrite (REWRITES):
Brave keys farbling levels on ContentSettingsType::BRAVE_WEBCOMPAT_* values it
adds to Chromium's content settings enum; we use our own enum instead, so the
content-settings plumbing (mojom, registry, UMA tables, worker proxies) is not
needed.

  import_brave_farbling.py --brave-core <checkout at a tag> --out <dir>
"""

import argparse
import re
import shutil
import subprocess
import sys
from pathlib import Path

# Override files (brave-core chromium_src/...) that implement farbling.
# Left out: navigator_ua.cc (hides the Brave brand), event_source.cc and
# websocket_channel_impl.cc (connection pool limits, a separate feature),
# worker content-settings proxies (replaced by the Splash farbling policy).
OVERRIDES = [
    'third_party/blink/common/features.cc',
    'third_party/blink/renderer/core/core_initializer.cc',
    'third_party/blink/renderer/core/css/local_font_face_source.cc',
    'third_party/blink/renderer/core/css/media_values.cc',
    'third_party/blink/renderer/core/events/mouse_event.h',
    'third_party/blink/renderer/core/events/pointer_event.h',
    'third_party/blink/renderer/core/execution_context/navigator_base.cc',
    'third_party/blink/renderer/core/frame/local_dom_window.cc',
    'third_party/blink/renderer/core/frame/navigator_device_memory.cc',
    'third_party/blink/renderer/core/frame/navigator_language.cc',
    'third_party/blink/renderer/core/html/canvas/canvas_async_blob_creator.cc',
    'third_party/blink/renderer/core/html/canvas/html_canvas_element.cc',
    'third_party/blink/renderer/core/input/touch.h',
    'third_party/blink/renderer/core/page/chrome_client_impl.cc',
    'third_party/blink/renderer/core/page/create_window.cc',
    'third_party/blink/renderer/modules/canvas/canvas2d/base_rendering_context_2d.cc',
    'third_party/blink/renderer/modules/canvas/canvas2d/canvas_2d_recorder_context.cc',
    'third_party/blink/renderer/modules/canvas/canvas2d/canvas_rendering_context_2d.cc',
    'third_party/blink/renderer/modules/keyboard/navigator_keyboard.cc',
    'third_party/blink/renderer/modules/mediastream/media_devices.cc',
    'third_party/blink/renderer/modules/plugins/dom_plugin_array.cc',
    'third_party/blink/renderer/modules/speech/speech_synthesis.cc',
    'third_party/blink/renderer/modules/webaudio/analyser_handler.cc',
    'third_party/blink/renderer/modules/webaudio/audio_buffer.cc',
    'third_party/blink/renderer/modules/webaudio/realtime_analyser.cc',
    'third_party/blink/renderer/modules/webaudio/realtime_analyser.h',
    'third_party/blink/renderer/modules/webgl/webgl2_rendering_context_base.cc',
    'third_party/blink/renderer/modules/webgl/webgl_rendering_context_base.cc',
    'third_party/blink/renderer/modules/webgpu/gpu_adapter.cc',
    'third_party/blink/renderer/modules/webusb/usb_device.cc',
]

# Brave's own files (brave-core paths) the overrides need.
BRAVE_FILES = [
    'third_party/blink/renderer/core/farbling/brave_session_cache.cc',
    'third_party/blink/renderer/core/farbling/brave_session_cache.h',
    'third_party/blink/renderer/platform/brave_audio_farbling_helper.cc',
    'third_party/blink/renderer/platform/brave_audio_farbling_helper.h',
    'third_party/blink/renderer/bindings/core/webgl/webgl_farbled_extension_handler.cc',
    'third_party/blink/renderer/bindings/core/webgl/webgl_farbled_extension_handler.h',
    'third_party/blink/renderer/brave_farbling_constants.h',
    'third_party/blink/renderer/brave_font_whitelist.cc',
    'third_party/blink/renderer/brave_font_whitelist.h',
    'components/brave_shields/core/common/farbling_prng.h',
    'components/brave_shields/core/common/features.cc',
    'components/brave_shields/core/common/features.h',
    'components/brave_shields/core/common/shields_settings.mojom',
    'components/brave_user_agent/common/brand_names.h',  # used by brave_session_cache.cc
    'LICENSE',
]

# GN glue: hook patches that add Brave sources/deps to Blink targets. The
# variables they use are defined by our own //brave/.../includes.gni (written
# by hand, farbling sources only), not Brave's.
GN_HOOKS = [
    'third_party-blink-renderer-core-BUILD.gn.patch',
    'third_party-blink-renderer-platform-BUILD.gn.patch',
]

REWRITES = [
    (re.compile(r'\bContentSettingsType::BRAVE_WEBCOMPAT_'), 'brave::WebcompatType::BRAVE_WEBCOMPAT_'),
    # Every remaining ContentSettingsType in the vendored files is Brave's
    # webcompat key (checked at import time below).
    (re.compile(r'\bContentSettingsType\b'), 'brave::WebcompatType'),
    (re.compile(r'#include "components/content_settings/core/common/content_settings_types.h"'),
     '#include "brave/third_party/blink/renderer/core/farbling/webcompat_type.h"'),
]


def webcompat_header(values):
    """Our replacement for Brave's ContentSettingsType additions. Order
    matters: the session cache checks NONE < type < ALL."""
    middle = sorted(v for v in values if v not in ('BRAVE_WEBCOMPAT_NONE', 'BRAVE_WEBCOMPAT_ALL'))
    body = ''.join(f'  {v},\n' for v in ['BRAVE_WEBCOMPAT_NONE', *middle, 'BRAVE_WEBCOMPAT_ALL'])
    return ('// Generated by SplashBrowser import_brave_farbling.py. Replaces the\n'
            '// ContentSettingsType::BRAVE_WEBCOMPAT_* values Brave adds to Chromium.\n'
            '#ifndef BRAVE_THIRD_PARTY_BLINK_RENDERER_CORE_FARBLING_WEBCOMPAT_TYPE_H_\n'
            '#define BRAVE_THIRD_PARTY_BLINK_RENDERER_CORE_FARBLING_WEBCOMPAT_TYPE_H_\n\n'
            'namespace brave {\n\nenum class WebcompatType {\n' + body + '};\n\n}  // namespace brave\n\n'
            '#endif  // BRAVE_THIRD_PARTY_BLINK_RENDERER_CORE_FARBLING_WEBCOMPAT_TYPE_H_\n')


def patch_name(chromium_path):
    return chromium_path.replace('/', '-') + '.patch'


def hook_patches(brave, overrides):
    """Brave patches the overrides need: ones that place a BRAVE_* macro an
    override defines, plus Brave's patch for the same file or its .h/.idl."""
    patches = {p.name: p.read_text(errors='replace') for p in (brave / 'patches').glob('*.patch')}
    chosen = {}
    for path in overrides:
        text = (brave / 'chromium_src' / path).read_text()
        for macro in set(re.findall(r'#define\s+(BRAVE_[A-Z0-9_]+)', text)):
            for name, body in patches.items():
                if re.search(r'^\+.*\b' + macro + r'\b', body, re.M):
                    chosen.setdefault(name, f'places {macro} ({path.rsplit("/", 1)[-1]})')
        stem = path.rsplit('.', 1)[0]
        for sibling in (path, stem + '.h', stem + '.idl'):
            if patch_name(sibling) in patches:
                chosen.setdefault(patch_name(sibling), f'companion of {path.rsplit("/", 1)[-1]}')
    for name in GN_HOOKS:
        chosen.setdefault(name, 'GN glue')
    return chosen


def copy(src, dst):
    dst.parent.mkdir(parents=True, exist_ok=True)
    text = src.read_text()
    real = [m for m in re.findall(r'ContentSettingsType::(\w+)', text) if not m.startswith('BRAVE_WEBCOMPAT_')]
    if real:
        sys.exit(f'{src}: uses real content settings types {real}; the rewrite would break it')
    for pattern, repl in REWRITES:
        text = pattern.sub(repl, text)
    dst.write_text(text)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--brave-core', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    args = ap.parse_args()
    brave, out = args.brave_core.resolve(), args.out.resolve()

    missing = [p for p in BRAVE_FILES if not (brave / p).exists()]
    if missing:
        sys.exit('missing in brave-core checkout: ' + ', '.join(missing))
    # An override Brave removed upstream is usually no longer needed (the
    # hook moved or Chromium changed); report it so the update PR shows it.
    gone = [p for p in OVERRIDES if not (brave / 'chromium_src' / p).exists()]
    for p in gone:
        print(f'warning: brave-core no longer has chromium_src/{p}; skipped', file=sys.stderr)
    overrides = [p for p in OVERRIDES if p not in gone]

    shutil.rmtree(out / 'brave', ignore_errors=True)
    shutil.rmtree(out / 'patches' / 'brave', ignore_errors=True)
    for p in BRAVE_FILES:
        copy(brave / p, out / 'brave' / p)
    for p in overrides:
        copy(brave / 'chromium_src' / p, out / 'brave' / 'chromium_src' / p)

    values = set()
    for f in (out / 'brave').rglob('*'):
        if f.is_file():
            values |= set(re.findall(r'WebcompatType::(BRAVE_WEBCOMPAT_\w+)', f.read_text(errors='replace')))
    (out / 'brave/third_party/blink/renderer/core/farbling/webcompat_type.h').write_text(webcompat_header(values))

    hooks = hook_patches(brave, overrides)
    pdir = out / 'patches' / 'brave'
    pdir.mkdir(parents=True)
    for name in sorted(hooks):
        shutil.copy(brave / 'patches' / name, pdir / name)
    (pdir / 'series').write_text(''.join(f'{n}\n' for n in sorted(hooks)))

    rev = subprocess.run(['git', '-C', str(brave), 'rev-parse', 'HEAD'], capture_output=True, text=True).stdout.strip()
    tag = subprocess.run(['git', '-C', str(brave), 'describe', '--tags', '--exact-match'], capture_output=True, text=True).stdout.strip()
    (out / 'brave' / 'README.chromium').write_text(
        'Name: Brave fingerprint randomisation (farbling)\n'
        'URL: https://github.com/brave/brave-core\n'
        f'Revision: {rev} ({tag})\nLicense: MPL-2.0\nLicense File: LICENSE\n\n'
        'Vendored by SplashBrowser spikes/farbling/import_brave_farbling.py.\n'
        'Local modifications: ContentSettingsType::BRAVE_WEBCOMPAT_* rewritten to\n'
        'brave::WebcompatType::BRAVE_WEBCOMPAT_*; see the Splash glue for the\n'
        'farbling policy that replaces Brave Shields settings.\n')

    plus = sum(len(re.findall(r'^\+(?!\+\+)', (pdir / n).read_text(), re.M)) for n in hooks)
    print(f'{len(BRAVE_FILES)} brave files, {len(overrides)} overrides, {len(hooks)} hook patches (+{plus} lines)')
    for name in sorted(hooks):
        print(f'  {name}: {hooks[name]}')


if __name__ == '__main__':
    main()
