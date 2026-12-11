# Unsaved-work badge on clean or reloaded tabs (2026-12-12)

A GitHub Actions tab reportedly showed the unsaved-work badge even after a refresh. On Ubuntu 26.04.1 with GNOME Wayland,
GTK 4.22.4, libadwaita 1.9.1 and bundled CEF, two local regressions reproduced the symptoms. Clicking a clean page with a
registered `beforeunload` handler caused the sweep to display a pen, even though the field was untouched. A marked form kept
its pen after a committed reload while selected. The authenticated GitHub Actions page was unavailable for verification.

A registered handler keeps an interacted-with background tab protected as a precaution. Invoking it to find out whether it
would prompt can run page cleanup, as measured in [the sweep cleanup tests](2026-12-10-sweep-page-cleanup.md). The pen reflects
detected form edits. Browsah clears the previous document's badge when a new main-frame document commits. Same-document
address changes keep the badge because the edits can still be present.

The `sweep` section exercises both cases through the tab strip and the reload action, checks that background sweeping leaves a
registered handler untouched, and checks that a same-document address change preserves the badge.

```bash
test_root=$(mktemp -d)
XDG_CONFIG_HOME="$test_root/config" XDG_DATA_HOME="$test_root/data" \
  XDG_CACHE_HOME="$test_root/cache" scripts/test selftest sweep,probe
```
