# Icons in address-bar suggestions

**Date:** 2026-12-12

Browsah prefixed open-tab titles with `□` and bookmark titles with `★`. The
favicon beside the title was a separate image. A local page with a cached
favicon reproduced the square in the suggestion popover on GNOME Wayland
(Ubuntu 26.04.1, GTK 4.22.4, libadwaita 1.9.1 and bundled CEF 156.5.0).

Suggestion rows now use Lucide icons for open tabs, bookmarks and history.
The site favicon has its own column. Titles show the page or bookmark title
verbatim, with the URL as the fallback for an empty title.

The checks below exercise local pages and scripted GTK input. The `favicon`
section checks both the kind icon and the site favicon on tab and bookmark
suggestions. The `suggest` section checks history suggestions and keyboard
selection.

```bash
test_dir="$(mktemp -d)"
XDG_CONFIG_HOME="$test_dir/config" XDG_DATA_HOME="$test_dir/data" \
XDG_CACHE_HOME="$test_dir/cache" BROWSAH_SHOTS="$test_dir/shots" \
scripts/test selftest suggest,favicon
```
