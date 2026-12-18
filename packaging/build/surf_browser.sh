# surf-browser - Surf (SurfBrowser, formerly SplashBrowser): a CEF (Chromium) engine under a GTK4 and
# libadwaita interface. Needs gtk4, splash_adwaita, cmake, ninja, and the
# cef package (the CEF build it compiles against and runs on, in
# /usr/lib/cef), whose libcef.so needs nss and nspr.
# Crates are vendored in the release tarball: offline build.
export CARGO_HOME="$PWD/.cargo-home"
export CEF_PATH=/usr/lib/cef
cargo build --release --offline -p surf-browser

# The binary, with CEF's runtime files next to it: Chromium looks for them
# (and for its sandbox helper) in the binary's folder, and the binary finds
# libcef.so there ($ORIGIN). They are links into the cef package.
lib=/usr/lib/surf-browser
rm -rf "$lib"
install -v -D -m755 target/release/surf-browser "$lib/surf-browser"
for f in /usr/lib/cef/*; do
    case "$(basename "$f")" in
        include|libcef_dll|cmake|CMakeLists.txt|archive.json|CREDITS.html) ;;
        *) ln -sv "$f" "$lib/" ;;
    esac
done
ln -sfv ../lib/surf-browser/surf-browser /usr/bin/surf-browser

# SplashBrowser was its name before 0.3.0: its files go, so there is one
# browser in the menus (each user's profile moves on Surf's first start)
rm -rf /usr/lib/splash-browser /usr/share/splash-browser
rm -fv /usr/bin/splash-browser /usr/share/applications/com.splashos.Browser.desktop \
    /usr/share/splashos/settings/com.splashos.Browser.json

install -v -D -m644 data/com.splashos.Surf.desktop /usr/share/applications/com.splashos.Surf.desktop
install -v -D -m644 data/com.splashos.Surf.svg /usr/share/icons/hicolor/scalable/apps/com.splashos.Surf.svg
gtk4-update-icon-cache -qtf /usr/share/icons/hicolor 2>/dev/null || true
# content blocking: uBO's scriptlets and redirects, and the filter lists as
# of the release (the browser keeps newer ones in each user's data folder)
rm -rf /usr/share/surf-browser/adblock
install -v -D -m644 adblock/resources.json /usr/share/surf-browser/adblock/resources.json
install -v -D -m644 -t /usr/share/surf-browser/adblock/lists adblock/lists/*.txt
# its settings in SplashOS Settings
install -v -D -m644 data/settings/com.splashos.Surf.json /usr/share/splashos/settings/com.splashos.Surf.json

# the default browser for web pages and links
apps=/usr/share/applications/mimeapps.list
grep -q '^\[Default Applications\]' "$apps" 2>/dev/null || printf '[Default Applications]\n' >> "$apps"
sed -i 's/=com\.splashos\.Browser\.desktop$/=com.splashos.Surf.desktop/' "$apps"
for t in text/html application/xhtml+xml x-scheme-handler/http x-scheme-handler/https; do
    grep -q "^$t=" "$apps" || sed -i "/^\[Default Applications\]/a $t=com.splashos.Surf.desktop" "$apps"
done
update-desktop-database -q /usr/share/applications 2>/dev/null || true
