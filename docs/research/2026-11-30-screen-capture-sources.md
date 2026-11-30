# Why the screen-sharing picker only offers monitors

**2026-11-30 · [Issue #1](https://github.com/gregbacchus/browsah/issues/1).** Measured with the installed Browsah 0.7.4 and bundled CEF 156.0.28 (`57389f0`, Chromium 156.0.8078.88), on Ubuntu with GNOME 50, native Wayland, xdg-desktop-portal 1.21.1 and the GNOME portal backend 50.0. Used a throwaway profile and a local page, not Teams.

## Measured

- Browsah already uses PipeWire via the native ScreenCast portal. With a display stream held open, the session bus showed `CreateSession`, `SelectSources` and `Start`. `SelectSources` sent `types=1` and `multiple=false`.
- The portal advertised `AvailableSourceTypes=7`: monitor (`1`), window (`2`) and virtual monitor (`4`), as defined in the [ScreenCast spec](https://github.com/flatpak/xdg-desktop-portal/blob/main/data/org.freedesktop.portal.ScreenCast.xml). The caller asked for monitors only; the portal did not lack window support. There is no browser-tab source type in this API.
- The original **Screen share** button in `bench/pages/edge.html` logged `granted (video Screen)` but did not produce a portal call in the button-only run. Its generic permission helper stopped the tracks as soon as the promise resolved. A separate request that kept the stream alive produced the trace above. The track reported `deviceId: "screen:-1:0"` and no `displaySurface` in that sample. No portal source was selected and no desktop frames were inspected.
- The updated **Screen share snapshot** button waits for a video frame, displays it on the page, and stops the stream. A focused CDP check using a synthetic canvas stream in the installed CEF verified the image pixels and track cleanup; simulated picker denial cleared the image and re-enabled the button. Real portal capture pixels were not tested.

## Why, from the shipped versions' source

Browsah uses windowless CEF Alloy and its media permission callback can only grant or deny access. [CEF's media access code](https://github.com/chromiumembedded/cef/blob/57389f0/libcef/browser/media_access_query.cc#L206-L220) defaults to `TYPE_SCREEN` with source ID `-1` when the request does not already carry a source ID. [Chromium's desktop capture device](https://github.com/chromium/chromium/blob/156.0.8078.88/content/browser/media/capture/desktop_capture_device.cc#L1417-L1444) routes that source to `CreateScreenCapturer`. The [Linux WebRTC screen capturer](https://webrtc.googlesource.com/src/+/19576e37870bfe5a0a910a32f98ff411f722f43a/modules/desktop_capture/screen_capturer_linux.cc) uses the PipeWire capturer with `CaptureType::kScreen`, which the [portal client](https://webrtc.googlesource.com/src/+/19576e37870bfe5a0a910a32f98ff411f722f43a/modules/desktop_capture/linux/wayland/screencast_portal.cc) passes on as `types=1`. [Chromium already enables PipeWire capture options](https://github.com/chromium/chromium/blob/156.0.8078.88/content/public/browser/desktop_capture.cc#L77-L79) when built with PipeWire support; adding a flag to enable it is not a fix.

## Window-only request probe

On the same GNOME Wayland installation, `getDisplayMedia({video: {displaySurface: 'window'}, audio: false, monitorTypeSurfaces: 'exclude'})` still sent `SelectSources(types=1)` (monitors). The website options did not fix the Alloy path.

In a second run, a test-only `LD_PRELOAD` shim changed only the `types` entry of `org.freedesktop.portal.ScreenCast.SelectSources` from `1` to `2` (windows only). The GNOME portal backend received `types=2` and proceeded to `Start`. This confirms the window-only request reaches the native chooser path. No source was selected and no pixels were captured. Chromium still returned the synthetic `screen:-1:0` device ID before selection, so the shim does not fix browser-side attribution and is not a shipping solution.

## What to try next (not implemented)

For **windows**, prototype a narrow CEF/Chromium change that lets the Alloy display-capture path request both monitors and windows (`types=3`) on Wayland when the site's restrictions permit it. WebRTC defines `kAnyScreenContent` for this. Keep the portal as the chooser and verify that Chromium reports and enforces the selected surface type correctly; changing just the portal mask is not sufficient evidence. For **tabs**, Chromium needs to capture the selected `WebContents`, not a compositor surface. That is separate browser-side work: a chooser must be able to pass the selected tab to the capture pipeline. A GTK picker alone cannot do that through the current permission API.

## Reproduce

On a GNOME Wayland session, open a monitor in one terminal:

```sh
gdbus call --session --dest org.freedesktop.portal.Desktop \
  --object-path /org/freedesktop/portal/desktop \
  --method org.freedesktop.DBus.Properties.Get \
  org.freedesktop.portal.ScreenCast AvailableSourceTypes
dbus-monitor --session "type='method_call',interface='org.freedesktop.portal.ScreenCast'"
```

In another terminal from the repo root, start a temporary profile (remove its directory after the browser exits):

```sh
tmp=$(mktemp -d)
export XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_DATA_HOME="$tmp/data"
export LD_LIBRARY_PATH=/opt/browsah
mkdir -p "$XDG_CONFIG_HOME/browsah"
printf 'permissions:\n  screen: allow\n' > "$XDG_CONFIG_HOME/browsah/config.yaml"
/opt/browsah/browsah profile add screen-capture-probe
/opt/browsah/browsah --profile=screen-capture-probe --remote-debugging-port=49183 \
  --url="file://$PWD/bench/pages/edge.html"
```

Connect a CDP client to the page's `webSocketDebuggerUrl` from `http://127.0.0.1:49183/json/list`. Send `Runtime.evaluate` with `userGesture: true` and expression `navigator.mediaDevices.getDisplayMedia({video:true}).then(s => { window.probeStream = s; }); 'requested'`. Read `SelectSources` in the trace. Cancel the picker or quit the throwaway profile; no need to approve a capture.
