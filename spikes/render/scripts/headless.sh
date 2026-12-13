#!/usr/bin/env bash
# Runs a command against a headless Wayfire from the SplashOS image, so the
# spike renders on the real target compositor without touching the host desktop.
#
#   scripts/headless.sh <workdir> <command...>
#
# Wayfire runs in bwrap with the image (/mnt/splashos, read-only) as root and
# its socket in <workdir>/run. The command runs on the host with
# WAYLAND_DISPLAY pointing there; DISPLAY is unset so GTK cannot fall back to
# the host's Xwayland.
set -euo pipefail

IMAGE=${SPLASH_IMAGE:-/mnt/splashos}
work=$(realpath "$1"); shift
run="$work/run"
mkdir -p "$run"
rm -f "$run"/wayland-* "$run"/wayfire-*

cat > "$run/wayfire.ini" <<'EOF'
[core]
plugins = ipc stipc
xwayland = false
background_color = \#0D1424FF

[output:HEADLESS-1]
mode = 1600x1000@60000
EOF

bwrap --ro-bind "$IMAGE" / --dev /dev --dev-bind /dev/dri /dev/dri --proc /proc \
      --tmpfs /tmp --tmpfs /run --bind "$run" /run/user/1000 \
      --setenv XDG_RUNTIME_DIR /run/user/1000 \
      --setenv WLR_BACKENDS headless --setenv WLR_HEADLESS_OUTPUTS 1 \
      --setenv WLR_RENDERER_ALLOW_SOFTWARE 1 \
      --unsetenv WAYLAND_DISPLAY --unsetenv DISPLAY \
      wayfire -c /run/user/1000/wayfire.ini > "$work/wayfire.log" 2>&1 &
wf=$!
trap 'kill $wf 2>/dev/null; wait $wf 2>/dev/null || true' EXIT

for _ in $(seq 100); do
    sock=$(ls "$run" | grep -E '^wayland-[0-9]+$' | head -1 || true)
    [ -n "$sock" ] && break
    sleep 0.1
done
if [ -z "${sock:-}" ]; then
    echo "headless wayfire did not start; log:" >&2
    cat "$work/wayfire.log" >&2
    exit 1
fi

env -u DISPLAY WAYLAND_DISPLAY="$run/$sock" GDK_BACKEND=wayland "$@"
