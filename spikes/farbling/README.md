# Spike 3: Brave fingerprint randomisation ("farbling") on CEF + ungoogled

Question: can Brave's farbling be carried on our CEF + ungoogled-chromium stack
without carrying Brave's browser (Shields UI, content-settings types, worker
proxies), and does the result survive a Chromium update with little work?

Answer: **yes for the renderer side**. The farbling code is 15 Brave files plus 29–30
`chromium_src` overrides. They need 22–24 small hook patches (+90 to +114 lines),
which apply cleanly on CEF + ungoogled when the stack order is right. One piece
of design is left: the farbling *policy* (level and per-site token, see below).
Nothing was compiled; the checks below stand in for a build.

## Tools

| file | what it does |
|---|---|
| `import_brave_farbling.py` | Vendors the farbling files from a brave-core tag into `brave/` and `brave/chromium_src/`. It picks the hook patches automatically (patches that place a `BRAVE_*` macro an override defines, plus `.h`/`.idl` companions and the GN glue), writes `patches/brave/series`, and rewrites `ContentSettingsType` to our generated `brave::WebcompatType`. If an override was removed upstream, it warns instead of failing. |
| `check_overrides.py` | Static "would it compile" check against a patched tree: each `#define X X_ChromiumImpl` rename still finds `X`, each hook macro has been placed, and each original file exists. |
| `redirect_cc.py` | A `cc_wrapper` that compiles `brave/chromium_src/X.cc` (or `splash/chromium_src/X.cc`, which wins) instead of `X.cc`. It replaces Brave's siso handler and chains to ccache via `SPLASH_CC_WRAPPER`. |
| `test_redirect_cc.sh` | Tests for the wrapper. They use a fake compiler and include a real `cc` compile where the override includes the original. |
| `../patch-stack/check_stack.py` | Now takes `--extra NAME=DIR` (git `-p1` patch sets) and `--drop PATCH`. |

## Results

Chromium 158.0.8127.108 (CEF 8127, ungoogled 158.0.8127.88-1, brave-core v1.100.62):

| order | result |
|---|---|
| brave hooks alone | 23/23 clean |
| cef → ungoogled → brave | brave: 20 clean, **2 failed** |
| cef → brave → ungoogled | brave: **22/22 clean**; ungoogled: same 4 known failures as spike 2, plus 2 extra fuzz merges |
| `check_overrides` on cef → brave → ungoogled | 43 renames/hooks, **0 problems** |
| negative control: unpatched tree | 28 problems (so the check does detect missing hooks) |

The 2 failures with brave last are ungoogled patches that edit the same lines:

- `add-flag-to-spoof-webgl-renderer-info` vs the WebGL `UNMASKED_RENDERER/VENDOR`
  hooks. With brave first, fuzz merges them correctly: Brave's hook goes before the `if`
  and ungoogled's spoof goes inside it, so Brave wins when farbling is on.
- Bromite `flag-fingerprinting-canvas-image-data-noise` (and
  `client-rects-and-measuretext`) vs the `getImageData` hook. These merge too, and
  both noise sources then stack. **Drop the two Bromite fingerprinting patches**:
  Brave's farbling replaces them and is per-site stable.

A third collision, `add-flag-to-remove-client-hints` vs Brave's `navigator_ua.cc`
hook, was removed by not porting `navigator_ua.cc`, which only hides the Brave brand.

**Stack order: CEF → Brave hooks → ungoogled → splash → domain substitution.**
Brave's patches are strict (`git apply`), while ungoogled's are applied with
`patch` and tolerate fuzz, so the strict set goes first.

Chromium 160.0.8195.7 (CEF 8195, brave-core v1.103.34):

| case | result |
|---|---|
| re-import at the matching Brave tag | importer warns that `canvas_rendering_context_2d.cc` is gone and finds 2 new hooks (`create_window.cc`, `base_rendering_context_2d.h`) automatically |
| cef → brave | 119 + **24/24 clean**; `check_overrides` **0 problems** |
| *stale* 158 import on 160 | 6 hooks fail; `check_overrides` 2 problems |

So the update workflow must **re-import from the brave-core tag that matches the
new Chromium**. Brave releases on every stable, usually within days.

## What is ported

- **Overrides:** canvas (toDataURL / toBlob / getImageData / measureText), WebAudio
  (AudioBuffer, AnalyserNode), WebGL / WebGL2 / WebGPU adapter info, navigator
  (hardwareConcurrency, deviceMemory, languages, plugins, keyboard), media device
  enumeration, speech voices, screen / pointer / touch coordinates, local fonts,
  and USB device serials.
- **Not ported:** `navigator_ua.cc` (Brave brand), EventSource / WebSocket pool
  limits (a separate feature), worker content-settings proxies, mixed-content
  checker, and everything browser-side.
- **Enum rewrite:** Brave adds `BRAVE_WEBCOMPAT_*` to `ContentSettingsType`,
  which is a mojom enum with UMA tables. We generate `webcompat_type.h` (19
  values, `NONE … ALL` order kept) and the importer rewrites the vendored files
  to use it. It refuses to import if a file uses a real content-settings type.

## Open item: the farbling policy

The vendored `brave_session_cache.cc` gets the level and token through
`WebContentSettingsClient`, using methods Brave adds to that class:
`GetBraveShieldsSettings`, `HasContentSettingsRules` and `IsReduceLanguageEnabled`.
The `local_dom_window.cc` override also calls `GetEphemeralStorageOriginSync`.
**If there is no client, or it has no rules, farbling is off.**

Plan: a Splash patch on the vendored session cache, kept as a patch that is
re-applied after each import, which swaps the client lookups for a
`splash::FarblingPolicy`:

- **level:** a global setting (later per-site), passed as a renderer switch from
  CEF `on_before_child_process_launch`;
- **token:** `HMAC(session key, top-level site of the StorageKey)`. The session
  key is random per browser session, so the token is stable per site within a
  session and unlinkable across sites and sessions, as in Brave.
  Trade-off: the key sits in the renderer process (Brave keeps it in the
  browser), so a compromised renderer could read it. That leaks only farbling
  seeds, not user data.
- **ephemeral storage:** trim that branch out of the `local_dom_window.cc`
  override; it is not farbling.

Our own `brave/third_party/blink/renderer/includes.gni` (farbling sources only)
also has to be written: Brave's version pulls in page graph and other modules.
Both of these need a real build to finish. That depends on the self-hosted
runner, as does the dmabuf check from spike 1.

## Running

```sh
python3 import_brave_farbling.py --brave-core <brave-core at tag> --out <dir>
python3 ../patch-stack/check_stack.py --src <src> --cef <cef> --ungoogled <ug> \
    --extra brave=<dir>/patches/brave --order cef,brave,ungoogled \
    --drop extra/bromite/flag-fingerprinting-canvas-image-data-noise.patch \
    --drop extra/bromite/fingerprinting-flags-client-rects-and-measuretext.patch
python3 check_overrides.py --overrides <dir>/brave/chromium_src --tree <work>/tree
./test_redirect_cc.sh
```

brave-core only needs a sparse checkout: `third_party/blink`,
`chromium_src/third_party/blink`, `components/brave_shields/core/common`,
`components/brave_user_agent/common`, `patches/third_party-blink-*` and `LICENSE`.
