# Segfault in libgtk after using a tab's indicator icon (2026-12-31)

Question: why did browsah 0.11.3 segfault twice on 2026-12-31 (18:24:12 and 19:28:09)?

Environment: Ubuntu 26.04, GTK 4.22.4 (`libgtk-4.so.1.2200.4`), GNOME Wayland, AMD GPU, `/opt/browsah` copy.

## Measured

- Both kernel lines show the same fault: address `0x18`, offset `0x1f5e07` in libgtk.
- Core dump of the 18:24 crash (the 19:28 one left none): the main thread was handling a `GdkMotionEvent`, walking a widget's
  parents up to the common ancestor (`AdwToolbarView`) and reached NULL. The widget it walked from is a `GtkImage` with no
  parent and pixel size 14. The other end is a page's `GtkPicture`, correctly in the tree.
- The only 14 px image in `src/` is the tab indicator's (`app/tabstrip.rs`, `refresh`).
- Memory was not short (no OOM kill).

## Cause (inferred from the above and the code, not reproduced)

`TabStrip::refresh` replaces the indicator button's image on every call (`set_icon_name("")`, then `set_child(new)`). It is
called on tab hover enter and leave, on page property changes and from layout. If the pointer is on the image when it is
replaced, GTK keeps the old, parentless image as the pointer target and crashes on a later motion event. The indicator shows for
unsaved typing, playing media and a tab group's arrow.

## Fix

Each tab keeps one indicator image and `refresh` only calls `set_from_gicon` on it. The `tabstrip` self-test section checks that
the image is the same, parented widget after a hover and an icon change; it failed before the fix and passes after. It does not
drive a real pointer, so the crash itself was never reproduced or seen to be gone.

## Not known

- Whether the 19:28 crash involved the same widget (same code address only).
- Whether the `gtk_widget_compute_point` assertion logged at 19:27:42, after a tab close, is related.
- Suspected, not measured: `size_allocate` → layout → `refresh` → new child may keep re-laying out the strip while a tab has
  an indicator.

## Reproduce the analysis

`apport-unpack /var/crash/_opt_browsah_browsah.1000.crash <dir>`, then `gdb /opt/browsah/browsah <dir>/CoreDump`. The dump
holds browser memory: delete the unpacked copy afterwards.
