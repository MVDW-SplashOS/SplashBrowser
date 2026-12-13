#!/usr/bin/env bash
# Tests redirect_cc.py with a fake compiler in a fake Chromium tree:
# overridden files are swapped, others untouched, -o and flags preserved,
# the override can #include the original, and a chained wrapper runs first.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
mkdir -p "$t/src/out/Release" "$t/src/a" "$t/src/brave/chromium_src/a" "$t/src/brave/chromium_src/b" "$t/src/splash/chromium_src/b" "$t/src/b" "$t/bin"
echo 'int orig_x(){return 1;}' > "$t/src/a/x.cc"
printf '#include <a/x.cc>\nint brave_x(){return orig_x()+1;}\n' > "$t/src/brave/chromium_src/a/x.cc"
echo 'int y(){return 2;}' > "$t/src/a/y.cc"
echo 'int orig_z(){return 3;}' > "$t/src/b/z.cc"
echo 'int splash_z(){return 4;}' > "$t/src/brave/chromium_src/b/z.cc"   # lower priority
printf '#include <b/z.cc>\nint splash_z(){return orig_z();}\n' > "$t/src/splash/chromium_src/b/z.cc"
cat > "$t/bin/fakecc" <<'EOF'
#!/bin/sh
echo "$@"
EOF
cat > "$t/bin/fakewrap" <<'EOF'
#!/bin/sh
echo "wrapped:" "$@"
EOF
chmod +x "$t/bin/fakecc" "$t/bin/fakewrap"
export PATH="$t/bin:$PATH"
cd "$t/src/out/Release"
fail=0
check() { if [ "$2" = "$3" ]; then echo "PASS $1"; else echo "FAIL $1: got '$2' want '$3'"; fail=1; fi; }

check "override swapped in" "$(python3 "$here/redirect_cc.py" fakecc -O2 -c ../../a/x.cc -o obj/a/x.o)" \
      "-O2 -c ../../brave/chromium_src/a/x.cc -o obj/a/x.o"
check "no override: untouched" "$(python3 "$here/redirect_cc.py" fakecc -c ../../a/y.cc -o obj/a/y.o)" \
      "-c ../../a/y.cc -o obj/a/y.o"
check "splash/ wins over brave/" "$(python3 "$here/redirect_cc.py" fakecc -c ../../b/z.cc -o z.o)" \
      "-c ../../splash/chromium_src/b/z.cc -o z.o"
check "chained wrapper" "$(SPLASH_CC_WRAPPER=fakewrap python3 "$here/redirect_cc.py" fakecc -c ../../a/x.cc)" \
      "wrapped: fakecc -c ../../brave/chromium_src/a/x.cc"
check "link step untouched" "$(python3 "$here/redirect_cc.py" fakecc -o out a.o b.o)" "-o out a.o b.o"

# A real compile: the override must see the original through <a/x.cc> (-I../..).
if command -v cc >/dev/null; then
    python3 "$here/redirect_cc.py" cc -I../.. -c ../../a/x.cc -o x.o
    syms=$(nm x.o | awk '{print $NF}' | grep -E '^_?Z?.*(orig_x|brave_x)' | sort | tr '\n' ' ')
    case "$syms" in *orig_x*brave_x*|*brave_x*orig_x*) echo "PASS real compile has original + override symbols";;
                    *) echo "FAIL real compile symbols: $syms"; fail=1;; esac
fi
exit $fail
