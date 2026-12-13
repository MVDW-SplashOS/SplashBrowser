# Spike 4: built-in adblock (adblock-rust + CEF)

Question: can Brave's `adblock` crate, driven from our Rust code through CEF's
public API, do what uBlock Origin does well enough to stand in for extensions
(the plan's biggest trade-off)? This covers network blocking, redirects,
cosmetic filtering and scriptlets, the last of which is what YouTube blocking
relies on.

Answer: **yes, with no Chromium patches**. All 21 local checks pass. On the live
YouTube site, uBO's scriptlets remove the video-ad schedule from the player
response. Performance and memory are small.

## How it works

| piece | where | how |
|---|---|---|
| network | browser process, network thread | `RequestHandler::resource_request_handler` → `Engine::check_network_request` (engine is `Send + Sync` without the crate's default `single-thread` feature). Returns `None` for allowed requests (no per-request object), otherwise a handler that cancels or redirects. |
| redirect resources (`$redirect=noop.js`) | browser | Chromium refuses to redirect subresources to the `data:` URL the engine returns, so a `ResourceHandler` serves the stub body itself. |
| `$removeparam` | browser | `request.set_url(rewritten)`; Chromium does an internal redirect. |
| cosmetic + scriptlets | renderer | `RenderProcessHandler::on_context_created` runs when a frame's script context is created, **before the first page script**. It evals the scriptlets, then a small bootstrap (`src/cosmetic.js`) that adopts a stylesheet with the hide rules and watches the DOM for generic class/id rules. |
| generic class/id lookups | renderer | native V8 function → `Engine::hidden_class_id_selectors`; only passed into the bootstrap closure, not reachable from page globals |
| renderer engine | renderer | a cosmetic-only engine, serialized (1.6 MB) plus resources (0.6 MB), sent in each browser's creation info (`extra_info` → `on_browser_created`). The renderer is sandboxed (it sees itself as PID 1) and can't read files. |
| scriptlet resources | build step | `tools/ubo_resources.py` converts uBO's current ES-module scriptlets (153: 99 injectable, 34 trusted) into adblock-rust resources without a JS runtime. The test run compiles all of them in Chromium (187 including redirect resources, 0 failures). Redirect resources come from adblock-rust's assembler. |

Two pitfalls found along the way:
- **`scriptletGlobals`**: uBO's helpers read a `scriptletGlobals` object that uBO's
  own wrapper defines. Without it, `json-prune` and most other scriptlets throw
  silently, so the bundle must be wrapped (Brave does the same).
- **Trusted lists**: uBO's YouTube rules use trusted scriptlets, so uBO's own
  lists are parsed with the trusted permission bit. Other lists are not, and the
  test checks that an untrusted list cannot use a trusted scriptlet.

## Results

`test` (local site; `*.test` mapped to a built-in server), 21/21 pass:

- **network:** third-party block, `$script` exception, image, `fetch()`,
  sub-frame, `$redirect` stub, `$removeparam`.
- **cosmetic:** site-specific, generic class, generic id, generic complex
  selector, generic class on an element added later, and normal content left
  visible.
- **scriptlets:** `set-constant` is seen by the first inline script,
  `json-prune` rewrites `JSON.parse`, scriptlets run in a same-site iframe, and
  trusted scriptlets are refused from an untrusted list.
- **cross-site:** after a cross-site navigation, which swaps the renderer process,
  the new site's rules apply and the old site's rules and scriptlets don't leak.

`bench` (EasyList, EasyPrivacy, uBO filters, uBO privacy; release build):

| | |
|---|---|
| rules | 148,241 (29,472 cosmetic), 203 resources |
| full engine build | 75–100 ms, +17 MB RSS (browser process) |
| cosmetic engine for renderers | 1.6 MB serialized + 0.6 MB resources; rebuilt in a renderer in ~1–8 ms |
| network check | 3.6 µs/request (18.8k synthetic requests) |
| per-page cosmetic lookup | 0.1–0.5 ms (YouTube: 467 selectors, 48 KB scriptlets) |
| generic class/id lookup | 0.12 ms for 600 classes/ids |

`browse https://www.youtube.com/watch?v=dQw4w9WgXcQ` (live, 2026-12-13):

| | no adblock | adblock |
|---|---|---|
| `ytInitialPlayerResponse.adPlacements` (the pre/mid-roll schedule) | **present** | **removed** |
| `#player-ads` (companion ad slot) | 1 child | empty |
| requests blocked | – | 10 of 83 (`log_event`, `api/stats/qoe`, `generate_204`) |
| hide rules applied | 0 | 466 |

The video page loaded and the player ran in both cases. This is one video on
one day, from this VM's region. YouTube changes its countermeasures often, and
reports from 2026 say it sometimes inserts ads into the video stream on the
server, which no client-side blocker can remove. What matters for us is staying
current with uBO's lists and scriptlets, which this design follows directly.

## Not covered yet

- **Procedural cosmetic filters** (`:has-text`, `:upward`, `:remove()`, …):
  the engine returns them as `procedural_actions`, and Brave applies them in its
  content script. We'd need the same (port Brave's applier). There were none for
  the pages benchmarked.
- **Isolated-world scriptlets** (22 of uBO's): these run in the main world here.
  CEF has no isolated-world API.
- **Stylesheet visibility:** pages can see and remove an adopted stylesheet.
  Brave uses Blink user stylesheets, which pages can't see; that would need a
  small CEF patch.
- **List updates for running renderers:** creation info is sent only once. Send
  updates through a process message with shared memory, or just apply them on
  new tabs.
- **Untested:** WebSocket and service-worker requests, `$csp`, `$removeheader`,
  `$document` blocking, `$replace` and `##^` HTML filtering (adblock-rust doesn't
  support the last two; neither does Brave).
- **Licensing:** uBO's scriptlets and lists are GPLv3 (EasyList: GPLv3/CC BY-SA).
  Download them at runtime or ship them as separate data files, like Brave's
  component updater does.

## Running

```sh
python3 tools/ubo_resources.py <uBlock checkout> ubo-scriptlets.json   # needs src/js/
cargo build --release   # shares the repo's target/ and .cef/ (see .cargo/config.toml)
B=../../target/release/splash-adblock-spike
$B test   --resources ubo-scriptlets.json --ublock <uBlock checkout>
$B bench  --lists <dir> --resources ubo-scriptlets.json --ublock <uBlock checkout>
$B browse <url> --lists <dir> --resources ubo-scriptlets.json --ublock <uBlock checkout> [--no-adblock]
```

`--lists` takes a directory of `.txt` lists. Lists named `ubo-*` are trusted.
Run with `WAYLAND_DISPLAY` and `DISPLAY` unset; CEF uses headless Ozone, so no
window opens.
