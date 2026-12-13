#!/usr/bin/env python3
"""cc_wrapper that compiles chromium_src overrides in place of Chromium files.

Set in args.gn:   cc_wrapper = "python3 ../../splash/build/redirect_cc.py"
Optionally chain: SPLASH_CC_WRAPPER=ccache (run as `ccache <compiler> ...`).

For a compile command `<compiler> ... -c ../../X.cc ...` run from out/<dir>,
if one of OVERRIDE_ROOTS/X.cc exists it is compiled instead. The override
#includes the original with <X.cc>; headers are found through the -iquote
flag the GN config adds. Brave does the same with a siso handler; a cc_wrapper
works with plain ninja and with siso run locally.
"""

import os
import sys

# Searched in order; relative to the Chromium src root.
OVERRIDE_ROOTS = ('splash/chromium_src', 'brave/chromium_src')


def redirect(args, src_root):
    """Returns args with the source file swapped for its override, if any."""
    try:
        i = args.index('-c') + 1
    except ValueError:
        return args
    if i >= len(args):
        return args
    source = args[i]
    if source.startswith('../../'):
        rel = source[len('../../'):]
    elif source.startswith('gen/'):
        rel = source[len('gen/'):]
    else:
        return args
    for root in OVERRIDE_ROOTS:
        candidate = os.path.join(src_root, root, rel)
        if os.path.isfile(candidate):
            return args[:i] + [os.path.join('../..', root, rel)] + args[i + 1:]
    return args


def main():
    args = sys.argv[1:]
    if not args:
        sys.exit('usage: redirect_cc.py <compiler> <args...>')
    # The build runs from out/<dir>; the src root is two levels up.
    src_root = os.environ.get('SPLASH_SRC_ROOT', os.path.normpath(os.path.join(os.getcwd(), '../..')))
    args = redirect(args, src_root)
    chain = os.environ.get('SPLASH_CC_WRAPPER')
    if chain:
        args = [chain] + args
    os.execvp(args[0], args)


if __name__ == '__main__':
    main()
