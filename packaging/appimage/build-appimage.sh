#!/bin/sh
# Packs Surf as an AppImage, for systems other than SplashOS.
#
#   build-appimage.sh BINARY CEF_DIR OUTPUT [ADBLOCK_DIR]
#
# BINARY: a release build of surf-browser. CEF_DIR: SplashOS's CEF build
# (the cef-<version> release of this repository, or /usr/lib/cef): its
# runtime files go next to the binary, as in the distro package. ADBLOCK_DIR:
# resources.json and lists/ (the release tarball's adblock/), so content
# blocking works from the first start. Needs appimagetool (APPIMAGETOOL=).
#
# Bundled: the libraries the browser and CEF need, except the ones every
# system has (excludelist, plus gdk-pixbuf, whose loaders are the system's,
# and systemd's); GTK's settings schemas; the Adwaita icons. The binary's
# RPATH ($ORIGIN) finds them, so nothing leaks into the programs Surf opens
# (no LD_LIBRARY_PATH). glibc is the system's: the AppImage runs where glibc
# is at least as new as the build machine's.
set -eu

[ $# -ge 3 ] || { echo "usage: $0 BINARY CEF_DIR OUTPUT [ADBLOCK_DIR]" >&2; exit 2; }
bin=$1 cef=$2 out=$3 adblock=${4:-}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
tool=${APPIMAGETOOL:-appimagetool}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/Surf.AppDir
lib=$app/usr/lib/surf-browser
share=$app/usr/share
mkdir -p "$lib" "$share/applications" "$share/icons/hicolor/scalable/apps" "$share/glib-2.0/schemas"

install -m755 "$bin" "$lib/surf-browser"
# CEF's runtime files; not chrome-sandbox: an AppImage cannot keep it setuid
# (AppRun turns to user namespaces, or no sandbox where there are none)
for f in "$cef"/*; do
    case "$(basename "$f")" in
        include|libcef_dll|cmake|CMakeLists.txt|archive.json|CREDITS.html|chrome-sandbox|*-backup) ;;
        *) cp -a "$f" "$lib/" ;;
    esac
done

# the libraries, by name, that stay the system's. Besides the excludelist:
# what the system's graphics drivers (loaded into Chromium's GPU process and
# GTK) are built against. The AppImage needs a glibc at least as new as the
# build machine's, so the system's copies are at least as new as ours; ours
# would stop a newer driver from loading (no GPU buffers, black pages).
skip=$work/skip
grep -v '^#' "$here/excludelist" | sed 's/[[:space:]]*#.*//; /^$/d' > "$skip"
cat >> "$skip" << 'EOF2'
libgdk_pixbuf-2.0.so.0
libsystemd.so.0
libudev.so.1
libvulkan.so.1
libstdc++.so.6
libgcc_s.so.1
libwayland-client.so.0
libwayland-cursor.so.0
libwayland-egl.so.1
libwayland-server.so.0
libexpat.so.1
libz.so.1
libzstd.so.1
libdbus-1.so.3
libxkbcommon.so.0
EOF2
for f in "$lib/surf-browser" "$lib/libcef.so"; do
    ldd "$f" | awk '/=> \// {print $1, $3}'
done | sort -u | while read -r name path; do
    grep -qxF "$name" "$skip" && continue
    [ -e "$lib/$name" ] && continue
    cp -L "$path" "$lib/$name"
done
echo "bundled $(ls "$lib" | grep -c '\.so') libraries"

# GTK's settings (the file chooser keeps its own)
for s in /usr/share/glib-2.0/schemas/org.gtk.gtk4.*.gschema.xml; do
    cp "$s" "$share/glib-2.0/schemas/"
done
glib-compile-schemas "$share/glib-2.0/schemas"
# the interface's icons, whatever the system's theme has
mkdir -p "$share/icons/Adwaita"
cp -a /usr/share/icons/Adwaita/index.theme /usr/share/icons/Adwaita/symbolic "$share/icons/Adwaita/"
cp /usr/share/icons/hicolor/index.theme "$share/icons/hicolor/"

install -m644 "$repo/data/com.splashos.Surf.svg" "$share/icons/hicolor/scalable/apps/"
install -m644 "$repo/data/com.splashos.Surf.desktop" "$share/applications/"
if [ -n "$adblock" ]; then
    mkdir -p "$share/surf-browser/adblock/lists"
    cp "$adblock/resources.json" "$share/surf-browser/adblock/"
    cp "$adblock"/lists/*.txt "$share/surf-browser/adblock/lists/"
fi

# what appimagetool and desktops look for at the top
cp "$repo/data/com.splashos.Surf.desktop" "$repo/data/com.splashos.Surf.svg" "$app/"
ln -s com.splashos.Surf.svg "$app/.DirIcon"
install -m755 "$here/AppRun" "$app/AppRun"

ARCH=x86_64 "$tool" --no-appstream "$app" "$out"
