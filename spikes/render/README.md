# Rendering spike: CEF off-screen frames in a GTK4/libadwaita window

Question: can a Chromium engine (CEF, windowless) be shown inside a native
GTK4/libadwaita UI on SplashOS's Wayfire, with input, popups and good frame
pacing? And can frames reach the screen as dmabufs?

## Design

```
CEF (windowless, Ozone=wayland, external begin frames)
  ├─ OnAcceleratedPaint (dmabuf, lent for the callback only)
  │     └─ EGL import → GPU blit into one of ≤4 buffers we own
  │        (exported with EGL_MESA_image_dma_buf_export)
  │        → GdkDmabufTexture → GtkPicture in GtkGraphicsOffload
  └─ OnPaint (CPU BGRA; CEF's own fallback when its GPU can't share buffers)
        └─ GdkMemoryTexture → same GtkPicture
GTK frame clock tick → send_external_begin_frame (CEF paints in step with vsync)
GTK event controllers → send_mouse_*/send_key_event; <select> popups → overlay picture
CEF message loop runs on the GTK main loop (external message pump), so the CEF
UI thread is the GTK main thread.
```

Why the copy: CEF's docs say the dmabuf goes back to CEF's pool when
OnAcceleratedPaint returns and must be copied. One GPU blit per frame (about
0.4 ms on llvmpipe) is the price. Removing it means patching our CEF build to
let the client hold a frame until GTK releases it (a candidate
`patches/splash/` patch).

## Results (2026-12-13, VM with virtio-gpu without 3D, Mesa llvmpipe)

Tested on the SplashOS image's own Wayfire 0.10.1, run headless:

| Check | Result |
|---|---|
| dmabuf pipeline (`--selftest-dmabuf`: udmabuf → EGL import → blit → export → GTK import, buffer pool and recycling) | **PASS**, 4/4 |
| CEF page rendered in the libadwaita window (compositor screenshot) | **works** |
| CSS animation, frame pacing with GTK frame clock + Ozone wayland | **~59.5 fps on a 60 Hz output**, 0 dropped, 0.35–0.5 ms per frame on the GTK side |
| Ozone headless instead | ~120 paints/s on a 60 Hz output (twice per frame, wasted work) |
| Keyboard: click the field and type via the GTK key path | **works** (`echo:` line updates) |
| `<select>` popup (CEF popup layer → overlay picture) | **works** |
| GTK creates a Wayland subsurface for the page (GraphicsOffload) | yes (`GDK_DEBUG=offload`) |
| **CEF delivering dmabufs** | **not verified.** No usable GPU here: with Ozone headless the GPU process fails ("No suitable EGL configs"); with Ozone wayland it runs but Chromium picks software compositing. In both cases CEF falls back to OnPaint. |

**Still to do on real hardware (Intel/AMD laptop running SplashOS):** run with
defaults and check the log shows `dmabuf frames: …` instead of `cpu frames: …`,
then check with `GDK_DEBUG=offload` that the page is really offloaded (only
dmabuf textures can be).

Known issues found:
- The offloaded page covers the window's rounded bottom-right corner. Fix it by
  insetting the view or turning offload off while windowed.
- Not done in the spike: IME (preedit/commit through GtkIMContext), drag and
  drop, touch, DevTools, HiDPI tests (scale is plumbed but untested), and the
  clipboard (Ozone wayland may give us this for free; untested).

## Running

Needs the SplashOS image mounted (read-only is enough) and /dev/udmabuf access.

```sh
cargo build
sudo mount -o ro,noload /dev/vda3 /some/dir
export SPLASH_IMAGE=/some/dir CEF_PATH=$PWD/../../.cef/158.0.7
scripts/headless.sh /tmp/hl ../../target/debug/splash-render-spike --selftest-dmabuf
SPLASH_INPUT_TEST=1 scripts/headless.sh /tmp/hl \
    bash -c '../../target/debug/splash-render-spike & sleep 10; grim shot.png; kill %1'
```

`scripts/headless.sh` runs the image's Wayfire headless in bwrap and points the
app at it, so nothing opens on the host desktop. Knobs (`SPLASH_FRAMES`,
`SPLASH_OZONE`, `SPLASH_BEGIN_FRAME`, `SPLASH_SYNC`, `SPLASH_INPUT_TEST`,
`SPLASH_SCREENSHOT`) are documented at the top of `src/main.rs`.

The spike uses upstream prebuilt CEF 158 via the `cef` crate (cef-rs). The
real browser will build its own CEF with ungoogled-chromium and Brave patches.
