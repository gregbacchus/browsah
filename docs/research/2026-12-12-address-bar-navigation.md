# Address bar during navigation and connection errors

**Date:** 2026-12-12

On Ubuntu 26.04.1, GNOME Wayland, GTK 4.22 and bundled CEF 156.5.0 inputs to the
address bar reproduced [issue #2](https://github.com/gregbacchus/browsah/issues/2).
Before a delayed loopback response, GTK displayed the previous page's URL again.
On connection refusal, Chromium showed its built-in error document and its visible
navigation entry held the failed URL. CEF did not call the address-change handler
for that document.

The focused pane now holds the resolved address for the entry while Chromium
navigates. After the load settles, Browsah reconciles the reported address with
Chromium's visible entry. The local checks exercise a pending request, a redirect,
a stopped navigation and a refused connection. Those fixtures use loopback
addresses and GTK's emitted signals.

```bash
test_dir="$(mktemp -d)"
XDG_CONFIG_HOME="$test_dir/config" XDG_DATA_HOME="$test_dir/data" \
XDG_CACHE_HOME="$test_dir/cache" scripts/test selftest basic
```
