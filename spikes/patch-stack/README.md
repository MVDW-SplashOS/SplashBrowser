# Patch-stack spike: ungoogled-chromium on top of CEF

Question: does ungoogled-chromium's patch series apply to a CEF-patched
Chromium tree, and what does keeping both in sync cost?

`check_stack.py` applies CEF's series the way CEF does (`git apply -p0
--ignore-whitespace`, strict, from `patch/patch.cfg`) and ungoogled's the way
ungoogled does (`patch -p1 --ignore-whitespace`, default fuzz), in any order.
It reports clean/offset/fuzz/failed per patch and keeps `.rej` files.
`--list-files` prints the files the patches touch, so only those need to be
pulled from the official `-lite` source tarball (about 1,100 of them, streamed
in about 35 s). No full checkout is needed. This is the seed of the bump
workflow's "does the stack still apply" job.

## Results (2026-12-13)

### Same milestone: Chromium 158.0.8127.108 (CEF branch 8127 = CEF 158.0.7)

ungoogled tag 158.0.8127.88-1 is the nearest one; there is no .108 tag.

| Order | CEF (118 patches) | ungoogled (110 patches) |
|---|---|---|
| ungoogled only | n/a | 105 clean, 3 offset, 1 fuzz, **1 failed** (1 hunk; .88→.108 drift) |
| CEF, then ungoogled | 118 clean | 85 clean, 19 offset, 2 fuzz, **4 failed** (5 hunks) |
| ungoogled, then CEF | 114 clean, **4 failed** | as above |

39 files are touched by both sets. The conflicts with CEF first:

| ungoogled patch | CEF patch | Resolution |
|---|---|---|
| core/disable-gcm | components_gcm_disable | Same intent (GCM off): keep ungoogled's version |
| core/remove-unused-preferences-fields (signin hunk) | signin_allowed_4276 | Same intent (sign-in off): keep ungoogled's version |
| extra/add-flag-to-show-avatar-button | chrome_runtime_views | Views UI feature, irrelevant with a GTK UI: **drop** |
| extra/add-flag-for-incognito-themes | chrome_runtime_views | Views UI feature: **drop** |

Pruning: no CEF-patched file is pruned. Domain substitution rewrites 57 of
the 479 CEF-patched files, so it has to run after all patches (as ungoogled
already does) and be reverted before a rebase.

### Milestone mismatch: Chromium 160.0.8195.7 (CEF beta branch 8195) with ungoogled 159.0.8154.58-1

| Order | ungoogled |
|---|---|
| ungoogled only | 28 clean, 53 offset, 10 fuzz, **16 failed (69 hunks)** |
| CEF, then ungoogled | **19 failed (72 hunks)** |

The CEF-caused failures are the same GCM and two Views patches as on 158.

## Conclusions for the engine pipeline

1. **Order: CEF patches first, then ungoogled, then brave/splash, then domain
   substitution.** CEF's tool is strict, so it should see a pristine tree.
2. **CEF's added cost is small and the same every milestone** (3–4 patches,
   always the same files). Resolve it once in our series: drop the two
   `extra/` Views patches and keep a small `splash/` patch that settles the GCM
   and sign-in overlaps. After that, same-milestone bumps should apply with
   at most a handful of drift hunks.
3. **Never forward-port ungoogled across milestones ourselves** (about 70
   hunks). The bump workflow should only propose a version when CEF has a
   stable build and ungoogled has a tag for the **same milestone**. A patch
   release gap within a milestone is fine (1 hunk here). CEF skipped 159
   entirely, so the pipeline must cope with skipped milestones (it just waits).
4. Use the strict check (`git apply`, no fuzz) for our own refreshed series in
   CI, so fuzz never piles up silently.

## Reproducing

```sh
git clone --depth 1 -b 8127 https://github.com/chromiumembedded/cef.git cef
git clone --depth 1 -b 158.0.8127.88-1 https://github.com/ungoogled-software/ungoogled-chromium.git ug
V=158.0.8127.108
./check_stack.py --list-files --cef cef --ungoogled ug | sed "s|^|chromium-$V/|" > members.txt
curl -s https://commondatastorage.googleapis.com/chromium-browser-official/chromium-$V-lite.tar.xz \
  | xz -dc -T0 | tar -x -C src --strip-components=1 -T members.txt
./check_stack.py --src src --work work --cef cef --ungoogled ug --order cef,ungoogled --json out.json
```
