# Which icons does the interface use?

**Date:** 2026-11-19

**Decision:** browsah's own icons come from [Lucide](https://lucide.dev), drawn from a **24 px grid with a 2 px stroke** (Lucide's own; 1.5 until 2026-12-15) (the proportions),
in the colour of the current style. Since 2026-12-15 they are **shown larger than GTK's usual 16 px, in room the buttons and rows already had** (see "Sizes" below). Use Lucide for any new icon. Stock GNOME symbolic icons are left only where nothing has been
converted yet.

Why: the stock set has no icon for some of what browsah does (a broom for swept tabs, a grid of circles for workspaces), and mixing
filled and outlined icons looked uneven. Lucide is one consistent outline family with a permissive licence (ISC; a few icons
derived from Feather are MIT; both texts are kept in `assets/icons/lucide/LICENSE`, which satisfies AGENTS.md's licence rule).

## What is converted

| Place | Icon |
|---|---|
| Reload | `rotate-cw` |
| Back, forward | `arrow-left`, `arrow-right` |
| Bookmark (not bookmarked, bookmarked) | `star-plus`, `star` filled |
| Downloads button | `arrow-down-to-line` |
| Main menu | `menu` |
| Workspace picker | `layout-grid-circles` (was `swatch-book`; `layout-grid` was another alternative) |
| History: Visited, Recently closed | `rotate-ccw-clock`, `trash` |
| A tab's status marker: unsaved work, playing | `pen-line`, `volume-2` |
| Bookmarks menu button | `list-star`: `list-video` with its triangle replaced by a small filled star (`list-star.svg`, modified). The header star and the star icons in lists are unchanged |
| Stop (toolbar, page menu) | `circle-stop` with the square filled instead of stroked (`circle-stop.svg`, modified; `fill` colour is set with the stroke colour) |
| Recently swept button | the broom with sparkles supplied for it (`swept-broom.svg`; Lucide's own `brush-cleaning` and `broom-sparkles` are different drawings). Its file had `stroke-width="1.5"`, which `icons::render` does not replace, so it stayed thinner than the rest after the stroke went to 2; it is now `2` like Lucide's files |
| New tab (tab bar), open in a new tab (history rows) | `plus` |
| Find bar: previous, next, close | `chevron-up`, `chevron-down`, `x`, at `icons::chrome_px()` like the header buttons |
| Downloads rows: cancel, open, show in folder, remove | `x`, `file`, `folder`, `trash-2` |
| An extension with no icon of its own | `puzzle` |
| Menu tick (current choice) | `check` |
| Move-to-workspace dialog's chooser, copy in the configuration view | `ellipsis-vertical`, `copy` |

`chevron-up`, `puzzle`, `folder`, `file`, `ellipsis-vertical` and `check` (2026-12-15) were taken from the Lucide repository at tag
`1.75.0` (`icons/<name>.svg`, the same drawing lucide-static publishes) with lucide-static's licence line and class added.

Still stock symbolic icons: a tab's close button (it follows the tab bar's colour by itself; a bound icon made for a tab opened after the
workspace tint was set would miss the tint override), the globe a tab or swept row shows when the page has no favicon, the crashed-tab
page's warning, and the window buttons.

## How it works

- `assets/icons/lucide/<name>.svg` are Lucide's files exactly as published (`lucide-static` 1.75.0). `src/icons.rs` writes them to
  `~/.cache/browsah/icons/hicolor/scalable/actions/browsah-<name>-dark.svg` and `-light.svg` with `stroke-width` 2 (`icons::STROKE`) and the colour
  set (`#ebebeb` dark, `#363636` light), and adds that folder to the icon theme's search path. `icons::bind(widget, icon)` sets a
  widget's `icon-name` and re-sets it when the desktop style changes (`adw::StyleManager` `dark`).
- **Why not symbolic icons:** GTK recolours a symbolic icon (a name ending in `-symbolic`) by forcing `fill` on its shapes, so an
  outline icon turns into solid blobs (measured: the broom became a filled lump). Ordinary icons keep their strokes, at the price of a
  fixed colour per style instead of the theme's own foreground, and no insensitive (greyed) look.
- Sizes: see the next section. (A first version showed every icon at 24 px; that was too large and was reverted to 16 px. The sizes below
  are the user's later request, 2026-12-15: larger without changing the layout. 24 px on the buttons and 22 px in menus was tried first and judged too large, so they were 20 px with a thicker stroke. Later the same day, on a computer at 100 % text scaling, 20 px looked too large: the user's work computer runs at 125 %, where 20 px matched. So they are now 16 px times the text scaling factor, with the 2 stroke kept.)
- The filled bookmark is Lucide's `star` with `fill` set on its shape (Lucide has no filled variants).

## Sizes (2026-12-15)

Every size marked "scaled" is 16 px times the desktop's text scaling factor (`icons::chrome_px()`, rounded): 16 px at 100 %, 20 px at
125 %, 24 px at 150 %. GTK has the factor as `gtk-xft-dpi` = 96 × factor × 1024 (`gdk/wayland/gdksettings-wayland.c`, from
`org.gnome.desktop.interface text-scaling-factor`); the header and tab bar CSS is reloaded when it changes, menus use it when they are
next built. The table's sizes are at 125 %.

| Place | Before | Now | Why it fits |
|---|---|---|---|
| Header bar buttons (main window, history dialog, any `adw::HeaderBar`), the extensions bar's icons (its stock icon and an extension's own artwork) | 16 px | scaled (`icons::chrome_px()`) | libadwaita gives an image button a 24 px content box with 5 px padding (34 x 34); a 16 px icon left 4 px empty on each side, a 20 px one leaves 2 px. The button stays 34 x 34 and the header 47 px |
| Tab bar action buttons (bookmarks menu, new tab) | 16 px | scaled | `tabstrip .slot button` is 34 x 34 with no padding |
| The page menu's row of icon-only buttons (back, forward, reload...) | 16 px | scaled | a button's content is at least 24 px high |
| Menu rows (`menu::row`: main menu, page menu, tab and group menus, bookmarks, back/forward history, workspace picker) | 16 px | scaled (`menu::lead_px()`) | Rows are already 24 px high inside. Sideways a larger icon would push every label right (and widen menus whose rows are at their natural width), so the extra size comes half from the button's left padding and half from the gap (`menu::pad_for`: 10 px each at 16 px, 8 at 20, 6 at 24, never under 4): the label starts at 36 px as before, the tick, chevron and shortcut keep their old size and gap |
| Unchanged | | | Tabs (the favicon would push the title, and the close button is 20 px), the address suggestions, history, recently swept, downloads and task manager lists, the window buttons |

The CSS is `chrome_icon_css` in `src/app/mod.rs`: it sizes only an image that is a chrome button's own child (`>` all the way; a
`gtk::MenuButton` with an icon name has a box in between, `menubutton > button > box > image`, which v0.10.0 missed, so the main menu,
downloads, recently swept and bookmarks buttons stayed at 16 px), because a
descendant selector such as `headerbar button image` also reaches the rows of a popover opened from that button. The stroke is set on the 24 px
grid, so the 2 stroke is drawn 1.33 px wide at 16 px and 1.67 px at 20 px (the old 1.5 stroke was 1 px at 16 px, 1.5 px at 24 px).

Not measured: the sizes above are libadwaita's stylesheet values (`_buttons.scss`, `_header-bar.scss` on `main`), not a picture. Check with
`BROWSAH_SHOTS=/some/dir scripts/test selftest frame,contrast` and the menu sections, and compare `frame-maximized.png` and the menu
pictures with ones from before the change.

## Measured and not measured

On the development machine (GNOME Wayland, dark style, libadwaita 1.9.1) the `swept` and `history` self-test sections draw the
header and the history window, and the pictures were looked at (`recently-swept-window`, `history-closed-reason`). Not checked: the
light style, a custom icon theme, fractional scales, a high-contrast theme, the greyed look of a disabled button (the back and forward
buttons keep their colour when disabled except for GTK's own dimming of the whole button).

Reproduce:

```bash
run_dir=$(mktemp -d)
XDG_DATA_HOME="$run_dir/data" XDG_CONFIG_HOME="$run_dir/config" \
  XDG_CACHE_HOME="$run_dir/cache" BROWSAH_SHOTS="$run_dir/shots" \
  scripts/test selftest swept
```
