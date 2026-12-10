# Sweeping could run cleanup in a live page (2026-12-10)

Google Meet calls reportedly ended early, and Teams recordings reportedly stopped after a similar delay. Teams live calls worked. The sweep probe used to dispatch a synthetic `beforeunload` event on every interacted-with live page it examined, including the selected tab. A site can use that event to tear down a call or stop playback. Browsah could therefore interrupt a page even when the sweep ultimately closed or discarded zero tabs.

## Evidence

- The `home` profile had a five-minute idle sleep rule. This shortens the interval for sweep probes to 150 seconds. The system journal showed that interval between successive passes. It did not contain a sweep action on a Meet or Teams URL in the inspected period.
- On Ubuntu 26.04.1, GNOME 50.1 Wayland, GTK 4.22.4, libadwaita 1.9.1 and Radeon 880M/890M, the bundled CEF 156.0.28 (Chromium 156.0.8078.88) ran both kinds of fixture cleanup exactly once during the old probe. The tests used a temporary XDG profile.
- With the fix, `probe` passed 26 checks with bundled CEF and again with the installed H.264/AAC runtime (CEF 156.0.26, Chromium 156.0.8078.88). With bundled CEF, `sweep` passed 32 checks and `jsdialog` passed 29.
- The reported Meet and Teams sessions were unavailable for testing. The browser behavior is reproducible using local pages. Its involvement in the reported service failures is inferred from the behavior and timing.

## Change and reproduction

The probe reads listener registrations using Chromium's DevTools console API. It protects a page the user has interacted with while a `beforeunload` listener is registered, including when that listener would allow a close. Chromium can still run the handler during a real navigation or close. The `probe` section covers both ways of registering a listener. The `sweep` section checks a selected page with a cleanup listener as well as the close and discard paths. `jsdialog` exercises real leave-page prompts. [Chrome DevTools console utilities](https://developer.chrome.com/docs/devtools/console/utilities)

```bash
for section in probe sweep jsdialog; do
    test_root=$(mktemp -d)
    XDG_CONFIG_HOME="$test_root/config" XDG_DATA_HOME="$test_root/data" \
        XDG_CACHE_HOME="$test_root/cache" scripts/test selftest "$section" || break
done
```

## Selected tabs and background media

The first fix still inspected the selected page. A regression test instrumented a property that the form probe reads and observed one read during a sweep of a selected page. The sweep now starts with background candidates only. Before applying a rule, it checks selection again and skips candidates that moved, closed or changed document during inspection.

For background calls, Browsah uses the CEF display handler's media access callback to track live capture across the tab. For playback it inspects each frame directly, including cross-origin frames, and looks for active media elements and a declared Media Session. Buffering and muted players count as active. If a frame fails to answer and no other frame reports playback, the sweep leaves the tab alone. A call with neither reported capture nor detectable playback can still qualify for sweeping. [CEF display handler](https://cef-builds.spotifycdn.com/docs/156.0/classCefDisplayHandler.html)

The `sweep` section tests a background, muted video waiting for its first frame inside a cross-origin iframe, then pauses it and checks that the normal discard rule applies. With CEF's fake device flag it also opens a microphone-only stream without a media element, tests its protection while the tab is in the background, then stops capture and checks that the close rule applies. On the same Wayland setup, all 39 checks passed with bundled CEF and again with the installed H.264/AAC runtime. The `sleep` and `probe` sections passed 24 and 26 checks with bundled CEF. The tests use temporary XDG profiles. Live Meet, Teams and physical capture devices were unavailable.

```bash
cargo build --release
test_root=$(mktemp -d)
XDG_CONFIG_HOME="$test_root/config" XDG_DATA_HOME="$test_root/data" \
  XDG_CACHE_HOME="$test_root/cache" LD_LIBRARY_PATH="$PWD/target/release" \
  BROWSAH_SELFTEST_ONLY=sweep ./target/release/browsah --selftest --use-fake-device-for-media-stream
```
