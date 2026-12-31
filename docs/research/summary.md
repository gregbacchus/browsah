# Findings summary and decisions

**Date:** 2026-11-16 · One-page roll-up of the research notes. Evidence, method and caveats are in
the linked notes; this page is what to read first.

**Scope of the evidence:** one machine (AMD Radeon 890M, Mesa 26, GNOME/Mutter on native
Wayland, display scale 2, GTK 4.22, CEF 156.5.0 via the `cef` crate), single runs, synthetic local
test pages. Nothing here is verified on other GPUs, other compositors, fractional scales, or
real websites.

## The approach

A Rust GTK4 application owns the window and all chrome. CEF renders each tab **windowless**
(off-screen) and hands us frames; we show them in a GTK widget. CEF never owns a window. Native
Wayland is a hard requirement and is met.

## Decisions (what to build on)

| Decision | Why | Evidence |
|---|---|---|
| **Windowless CEF into a GTK4 widget, native Wayland** | Only way to get a fully custom window with CEF on Wayland; works at 60 fps | [spike](cef-osr-wayland-spike.md) |
| **Use `OnAcceleratedPaint` (dmabuf into `GdkDmabufTexture`) as the main path**, keep `OnPaint` (readback) as a fallback | Zero copy; at 2880x1568 readback copies 1.1 GB/s and uses ~7x the main-process CPU and ~21 % more package power | [spike](cef-osr-wayland-spike.md), [multi-tab](cef-multi-tab-cost.md) |
| **Run CEF on its own UI thread** (`multi_threaded_message_loop`); never pump it from the GTK loop | Pumping from GTK pins the main thread at 100 % CPU (~10 W at idle) | [multi-tab](cef-multi-tab-cost.md#resolved-the-100--main-thread-spin-its-cause-and-fix) |
| **Marshal frames to the GTK thread** with `MainContext::invoke`; keep shared view state behind a mutex | CEF callbacks arrive on CEF's thread in the above mode | [multi-tab](cef-multi-tab-cost.md) |
| **Render at device resolution** (logical view + the real device scale factor, with `--disable-features=WaylandFractionalScaleV1`) | CEF paints at the scale itself: sharp, `devicePixelRatio` right, scrollbars right. (The first workaround, zoom by the scale at a 1x view, left scrollbars half size and saved zoom levels.) | [hidpi-scale.md](hidpi-scale.md) |
| **Text scaling is an extra device scale factor** (`text-scaling-factor` from GNOME's Large Text: CEF gets display scale x text scale and a window-divided-by-text view) | The page follows the desktop's text size, sharp, with scrollbars and input right; GTK itself only scales fonts. Measured with a forced factor, not yet on a Large Text machine. | [text-scale.md](text-scale.md) |
| **Bridge the clipboard through GTK** (copy/cut from `on_text_selection_changed`, paste via `ime_commit_text`) | Windowless Chromium's own clipboard never reaches the Wayland clipboard | [input](cef-input.md) |
| **Page copy buttons: a per-frame script reports clipboard data**, used only within 5 s of input | Chromium's own clipboard never reaches Wayland; see [text copy](page-copy-buttons.md) and [multi-format writes](2026-11-26-copy-page-image.md) |
| **Use Lucide icons: drawn from a 24 px grid, 1.5 px stroke, shown at the usual 16 px** | One consistent outline family with a permissive licence; GTK fills symbolic icons, so they are installed as ordinary icons per style (see [icons-lucide.md](icons-lucide.md)) |
| **Choose chrome icon strokes from the active window tint** | The higher-contrast stroke stays readable when tint brightness and desktop appearance differ. See [chrome icon contrast](navigation-icon-contrast.md). |
| **Keep the workspace picker on the toplevel surface** | Its input can be used for compositor activation of another window. See [workspace picker focus](workspace-picker-focus.md). |
| **Use regular weight for menu choices** | A shared CSS rule covers native menus, custom popovers and the workspace picker. See [menu item weight](menu-item-weight.md). |
| **Draw every menu with `menu.rs`** | Native GTK menus cannot show icons (measured), so every menu is a popover of icon rows; the tab bar has no libadwaita menu model, so only our popover opens. Real pointer grab not verified. See [menus](menus-icons-and-tab-menu.md). |
| **Jump to entries from Back and Forward** | A long press lists the tab’s native and saved entries. See [the history menu](navigation-history-menu.md). |
| **Use the profile palette and Wayland identity for DevTools** | Chromium still owns the native frame. See [DevTools appearance](devtools-branding.md). |
| **Update web app metadata on request** | Verify the manifest identity and keep local edits. See [web app manifest updates](webapp-manifest-updates.md). |
| **Test the painted theme of Chromium connection errors** | The built-in error page painted dark and light in the focused test. See [Chromium error page theme](chromium-error-page-theme.md). |
| **Show submitted URLs during navigation** | Keep the destination in the address bar and reconcile it with Chromium's visible entry when loading ends, including on a connection error. See [address bar during navigation](2026-12-12-address-bar-navigation.md). |
| **Show the suggestion type as a Lucide icon** | Keep the title and site favicon independent of the open-tab, bookmark or history marker. See [address-bar suggestion icons](2026-12-12-suggestion-icons.md). |
| **One CEF browser per tab; hide background tabs (`was_hidden`)** | Hidden tabs cost ~0 W and ~0 CPU; only memory (~45 MB each here) | [multi-tab](cef-multi-tab-cost.md) ; built in the app ([tabs](browser-tabs.md)) |
| **Inspect `beforeunload` listeners during tab sweeping** | A synthetic event can run cleanup in the selected tab while it is still open | [Sweep page cleanup](2026-12-10-sweep-page-cleanup.md) |
| **Show the pen for detected edits in the current document** | A leave handler alone can exist on a clean page. A committed reload clears the previous document's badge. | [Unsaved-work badge](2026-12-12-unsaved-work-badge.md) |
| **Do not replace a widget the pointer may be on** | GTK kept the old tab indicator image as its pointer target and segfaulted (inferred from a core dump) | [Tab indicator crash](2026-12-31-tab-indicator-crash.md) |
| **Skip the selected tab and protect background media during sweeping** | Capture and embedded playback can continue while the user browses elsewhere | [Selected tabs and background media](2026-12-10-sweep-page-cleanup.md#selected-tabs-and-background-media) |
| **Run Chrome extensions through Chromium's `--load-extension`** (CEF 156 has no extension API); install from the Web Store and check the package signature ourselves | Content scripts, MV3 service workers, native messaging and popups work unmodified; 1Password connected, unlocked and filled; the store download and RSA signature check worked against the real store | [chrome-extensions.md](chrome-extensions.md) |
| **Use an ordinary tab to display full workspace pins** | Share libadwaita's normal tab layout and keep pin behaviour in the workspace | [pinned tab size](pinned-tab-size.md) |
| **Preserve open workspaces on profile quit** | Keep the restore list when quitting the profile and use it on cold launches that name a workspace | [workspace restart](workspace-restart.md) |
| **Cap the frame rate of visible, unfocused tabs** (about 15 fps, 5 for tiny panes), raise on input | 10 busy tabs: 28 W at 60 fps vs 22 W (focused 60 + 9 at 15) vs 15 W (+9 at 5); ramp back to 60 fps in 3-110 ms | [frame rate](cef-variable-frame-rate.md) |

## Workarounds that are required

| Problem | Workaround | Status |
|---|---|---|
| Native Wayland delivers **no accelerated frames** on AMD/Mesa (`Unable to allocate frame for first frame capture: OOM?`) | `AMD_DEBUG=nodcc` in the environment of the CEF processes (set by the app at start-up) | Measured fix on this GPU; cause suspected (DCC-compressed buffer) not confirmed. Intel: `INTEL_DEBUG=noccs` is applied too, since it removed the same failure on an Intel + NVIDIA laptop ([intel-noccs.md](intel-noccs.md); only "no fallback" observed, not performance); NVIDIA reported to work without one |
| HiDPI blur | Real device scale factor to CEF; Wayland fractional-scale feature off | Verified at native scale 2; 1.5 and 1 only by forcing the scale on the same screen; mixed-DPI monitors untried |
| Frames never arrive (rare driver cases) | Fall back to `OnPaint` | Built: no accelerated frame within 3 s replaces the view with a readback one ([tabs note](browser-tabs.md#dmabuf-watchdog)); tested only by removing the AMD workaround |

Things that were tried and did **not** matter on Wayland: ANGLE backend choice (GL, EGL, Vulkan),
GPU sandbox flags, `--in-process-gpu`, passing GTK's `wl_surface` as `parent_window`, and
several `--disable-features`/`--enable-features` toggles (full list in the spike note).
`--ozone-platform=x11` also works but runs Chromium through XWayland, which breaks the
native-Wayland requirement.

## Measured numbers worth remembering

All at 2880x1568, native Wayland, zero-copy, single run each.

- **Idle window:** ~0.5-1 % main CPU and ~3 W package power, the same as an empty GTK window.
- **Hidden tab:** ~0 W, ~0.1 % CPU, ~44-48 MB memory. One renderer process per tab.
- **Visible busy tab:** about +2.7 W, ~43 % of a core, ~112 MB GPU memory each. Ten visible busy
  tabs saturate the GPU (39 fps achieved at a 60 fps cap).
- **Wake time to first fresh frame:** hidden ~8-9 ms, frozen ~8-14 ms, discarded (new browser,
  local page) ~70-80 ms. Real network pages will be slower.
- **Discarding a tab frees ~42 MB** (small test pages; real pages are larger). Freezing gave no
  measurable benefit over hiding.
- **Frame-rate ramp:** 3 ms from 30 fps, 45 ms from 15 fps, 110 ms from 5 fps.
- **Input latency** (event to next frame at GTK, excluding GTK drawing and scan-out): ~7-8 ms
  dmabuf, ~11 ms readback; independent of the frame cap for isolated inputs after idle.

## What is not known (biggest risks first)

1. **Input.** The scripted checks exercise mouse, wheel, keyboard, IME commit, focus,
   cursors, tooltips, `<select>` popups, clipboard and a context menu. Input to the next
   frame at GTK is ~7-8 ms (dmabuf). **Not verified:** real
   device input, a real IME (preedit, candidate window), drag selection, drag and drop,
   kinetic scrolling, accessibility ([input](cef-input.md)).
   Compositor-generated Wayland keys confirmed that the [keypress fix](2026-11-26-page-keypress.md)
   restores the correct shortcut character and preserves text entry.
2. **Other hardware.** AMD/Mesa on one GNOME session, and one Intel + NVIDIA laptop for the Intel fix (see [intel-noccs.md](intel-noccs.md)). NVIDIA rendering, other compositors
   (KDE, Sway), and fractional scales (125 %, 150 %) are untested; the Mesa workaround is
   GPU-specific.
3. **Real websites.** Everything was measured on tiny local pages: no network, video, WebGL,
   heavy JS, or ads.
4. **Power ground truth.** One whole-APU sensor with about +/-1 W noise, on the charger. Not
   cross-checked with battery discharge or an external meter.
5. **Sandbox and packaging.** The CEF sandbox is disabled in the spike; CEF's ~300 MB runtime
   needs a distribution plan (deb, Flatpak, tarball).
6. **Extensions.** No tab bridge (`chrome.tabs` is empty), no extension keyboard shortcuts or context-menu items, and extensions load only into the profile's shared storage context (measured: none in `storage: isolated` windows, so they cannot be allowed or denied per window, only shown or hidden); 1Password needs a root-owned browser binary and an allowlist entry ([chrome-extensions.md](chrome-extensions.md)).
7. **Upstream.** No CEF/Chromium maintainer statement or bug exists for the Mesa/Wayland
   failure; a minimal bug report is worth filing.
8. **Screen sharing.** Browsah asks the native Wayland ScreenCast portal to offer both screens
   and windows if it supports both, rather than CEF Alloy's default of screens only. The combined
   request was verified on GNOME Wayland. Tabs are outside the portal API. See
   [screen capture sources](2026-11-30-screen-capture-sources.md).

## Planned direction

Multiple profiles (one process and app id each), workspaces (a window of tabs) and web apps (own
app id, defaults from the web manifest), per-profile URL routing, cascading config and tab sweeping
are designed in [profiles-workspaces-design.md](profiles-workspaces-design.md). Measured there:
this CEF build plays VP8/VP9/AV1/Opus/MP3 but not H.264 or AAC.
The original capability probe did not play media. A third-party prebuilt CEF subsequently decoded
H.264 and AAC in an isolated test, but is older than browsah's bindings and is not yet verified
as a release dependency ([codec options](codec-options.md)).
Building a codec-enabled CEF may fit below upstream's 200 GB recommendation, but Linux peak space
and build time have not been measured here ([build resources](cef-build-resources.md)).
Copyright terms for the Karere patches, third-party notices, and codec patent licensing remain open
for distribution ([license investigation](cef-codec-licenses.md)).

## Where things are

| | |
|---|---|
| Browser code | [`src/app/`](../../src/app/) (shell and `BrowserView`), [`src/cef_rt.rs`](../../src/cef_rt.rs), [`src/frames.rs`](../../src/frames.rs), [`src/gpu.rs`](../../src/gpu.rs), [`src/config.rs`](../../src/config.rs) |
| Benchmark code | [`src/bench/`](../../src/bench/): `--bench=single`, `--bench=tabs`, `--bench=fps` |
| Test pages | [`bench/`](../../bench/) |
| Notes | [spike](cef-osr-wayland-spike.md), [multi-tab cost](cef-multi-tab-cost.md), [frame rate](cef-variable-frame-rate.md), [input](cef-input.md) |
| Next steps | [`docs/roadmap.md`](../roadmap.md) |
