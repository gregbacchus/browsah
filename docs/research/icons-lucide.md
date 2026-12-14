# Which icons does the interface use?

**Date:** 2026-11-19

**Decision:** browsah's own icons come from [Lucide](https://lucide.dev), drawn from a **24 px grid with a 1.5 px stroke** (the proportions),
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
| Recently swept button | the broom with sparkles supplied for it (`swept-broom.svg`; Lucide's own `brush-cleaning` and `broom-sparkles` are different drawings) |

Not converted yet, so still the stock symbolic icons: new tab, the downloads list's row buttons, find bar, tab group and
pinned-tab icons, the window buttons. When converting, add the file and a line in `src/icons.rs`; the toolbar will look uneven until
new tab follows.

## How it works

- `assets/icons/lucide/<name>.svg` are Lucide's files exactly as published (`lucide-static` 1.75.0). `src/icons.rs` writes them to
  `~/.cache/browsah/icons/hicolor/scalable/actions/browsah-<name>-dark.svg` and `-light.svg` with `stroke-width` 1.5 and the colour
  set (`#ebebeb` dark, `#363636` light), and adds that folder to the icon theme's search path. `icons::bind(widget, icon)` sets a
  widget's `icon-name` and re-sets it when the desktop style changes (`adw::StyleManager` `dark`).
- **Why not symbolic icons:** GTK recolours a symbolic icon (a name ending in `-symbolic`) by forcing `fill` on its shapes, so an
  outline icon turns into solid blobs (measured: the broom became a filled lump). Ordinary icons keep their strokes, at the price of a
  fixed colour per style instead of the theme's own foreground, and no insensitive (greyed) look.
- Sizes: see the next section. (A first version showed every icon at 24 px; that was too large and was reverted to 16 px. The sizes below
  are the user's later request, 2026-12-15: about 50 % larger, at least 33 %, without changing the layout.)
- The filled bookmark is Lucide's `star` with `fill` set on its shape (Lucide has no filled variants).

## Sizes (2026-12-15)

| Place | Before | Now | Why it fits |
|---|---|---|---|
| Header bar buttons (main window, history dialog, any `adw::HeaderBar`), the extensions bar's stock icon | 16 px | 24 px (`icons::CHROME_PX`, +50 %) | libadwaita gives an image button a 24 px content box with 5 px padding (34 x 34); a 16 px icon left 4 px empty on each side. The button stays 34 x 34 and the header 47 px |
| Tab bar action buttons (bookmarks menu, new tab) | 16 px | 24 px (+50 %) | `tabstrip .slot button` is 34 x 34 with no padding |
| The page menu's row of icon-only buttons (back, forward, reload...) | 16 px | 24 px (+50 %) | a button's content is at least 24 px high |
| Menu rows (`menu::row`: main menu, page menu, tab and group menus, bookmarks, back/forward history, workspace picker) | 16 px | 22 px (`menu::LEAD`, +37.5 %) | Rows are already 24 px high inside. Sideways a 24 px icon would push every label 8 px right (and widen menus whose rows are at their natural width), so the icon is 22 px and takes 3 px of the button's left padding (10 to 7 px, `menu::ROW_PAD`) and 3 px of the gap (10 to 7 px, `menu::ROW_GAP`): the label starts at 36 px as before, the tick, chevron and shortcut keep their old size and gap |
| Unchanged | | | Tabs (the favicon would push the title, and the close button is 20 px), extension artwork (20 px already; 24 px would widen its button, which has 10 px side padding), the address suggestions, history, recently swept, downloads and task manager lists, the find bar, the window buttons |

The CSS is `chrome_icon_css` in `src/app/mod.rs`: it sizes only an image that is a chrome button's own child (`>` all the way), because a
descendant selector such as `headerbar button image` also reaches the rows of a popover opened from that button. At 24 px the 1.5 stroke
of the 24 px grid is drawn 1.5 px wide (it was about 1 px at 16 px).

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
