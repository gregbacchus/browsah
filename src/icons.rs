//! Lucide icons (docs/research/icons-lucide.md): the toolbar and list icons are Lucide's, drawn from a 24 px grid with Lucide's own 2 stroke
//! (the proportions), shown at `chrome_px()` on the header bar and tab bar buttons and in menu rows: GTK's usual 16 px times the
//! desktop's text scaling factor, so they grow with the text (20 px at 125 %).
//!
//! GTK repaints a *symbolic* icon as filled shapes, which fills outline icons, so these are installed as ordinary icons, one file per
//! colour (dark and light style) in the cache folder, and every widget bound with `bind` follows the style. The SVGs themselves are
//! in `assets/icons/lucide/`, unchanged; the stroke width and colour are put in when the file is written.

use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

/// The grid every icon is drawn on (its `viewBox`). It is shown at whatever size the widget asks for.
pub const SIZE: i32 = 24;
/// The icons' size before text scaling: GTK's usual 16 px. On the window's chrome buttons (header bar, tab bar, extensions) and in menu
/// rows it is multiplied by the desktop's text scaling factor (`chrome_px`), so an icon keeps its size next to the text: 16 px at 100 %,
/// 20 px at 125 %. Up to 150 % (24 px) it sits inside the 24 px content box libadwaita gives an image button (34 px with its 5 px padding)
/// and the tab bar's 34 px action buttons, so no button moves (`app::chrome_icon_css`, docs/research/icons-lucide.md).
pub const NOMINAL_PX: i32 = 16;

/// The icon size for a text scaling factor: `NOMINAL_PX` times the factor, rounded, kept between 12 and 48 px.
pub fn px_for_scale(scale: f64) -> i32 {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    ((f64::from(NOMINAL_PX) * scale).round() as i32).clamp(12, 48)
}

/// The desktop's text scaling factor (GNOME's Large Text and text scaling setting). GTK gets it as `gtk-xft-dpi`, which is 96 × the
/// factor × 1024 (`gdk/wayland/gdksettings-wayland.c`); 1 when GTK has no value.
pub fn text_scale() -> f64 {
    gtk::Settings::default().map_or(1.0, |s| scale_from_xft_dpi(s.gtk_xft_dpi()))
}

/// `gtk-xft-dpi` (1/1024ths of a dot per inch, -1 for unset) as a text scaling factor.
pub fn scale_from_xft_dpi(xft_dpi: i32) -> f64 {
    if xft_dpi > 0 { f64::from(xft_dpi) / (96.0 * 1024.0) } else { 1.0 }
}

/// The size of the icons on the chrome buttons and in menu rows now (`px_for_scale` of `text_scale`).
pub fn chrome_px() -> i32 {
    px_for_scale(text_scale())
}

/// The stroke width on that grid: Lucide's own 2, drawn 1.33 px wide at 16 px and 1.67 px at 20 px (asked for thicker lines than 1.5).
pub const STROKE: f32 = 2.0;

/// One icon: its file, what to draw as a fallback if the files cannot be written, and whether the shape is filled.
#[derive(Clone, Copy, Debug)]
pub struct Icon {
    pub id: &'static str,
    svg: &'static str,
    fallback: &'static str,
    filled: bool,
}

macro_rules! icon {
    ($name:ident, $id:literal, $fallback:literal) => {
        pub const $name: Icon = Icon { id: $id, svg: include_str!(concat!("../assets/icons/lucide/", $id, ".svg")), fallback: $fallback, filled: false };
    };
}

icon!(ROTATE_CW, "rotate-cw", "view-refresh-symbolic");
icon!(ARROW_LEFT, "arrow-left", "go-previous-symbolic");
icon!(ARROW_RIGHT, "arrow-right", "go-next-symbolic");
icon!(STAR_PLUS, "star-plus", "non-starred-symbolic");
icon!(STAR, "star", "starred-symbolic");
icon!(ARROW_DOWN_TO_LINE, "arrow-down-to-line", "folder-download-symbolic");
icon!(MENU, "menu", "open-menu-symbolic");
icon!(LAYOUT_GRID_CIRCLES, "layout-grid-circles", "view-app-grid-symbolic");
icon!(ROTATE_CCW_CLOCK, "rotate-ccw-clock", "document-open-recent-symbolic");
icon!(TRASH, "trash", "user-trash-symbolic");
icon!(PEN_LINE, "pen-line", "document-edit-symbolic");
icon!(SWEPT_BROOM, "swept-broom", "edit-clear-all-symbolic");
icon!(EXTERNAL_LINK, "external-link", "document-open-symbolic");
icon!(APP_WINDOW, "app-window", "window-new-symbolic");
icon!(USERS, "users", "system-users-symbolic");
icon!(PICTURE_IN_PICTURE_2, "picture-in-picture-2", "window-new-symbolic");
icon!(LINK, "link", "insert-link-symbolic");
icon!(LINK_2, "link-2", "insert-link-symbolic");
icon!(TEXT_CURSOR, "text-cursor", "edit-select-all-symbolic");
icon!(DOWNLOAD, "download", "document-save-symbolic");
icon!(IMAGE, "image", "image-x-generic-symbolic");
icon!(COPY, "copy", "edit-copy-symbolic");
icon!(SEARCH, "search", "edit-find-symbolic");
icon!(TEXT_SELECT, "text-select", "edit-select-all-symbolic");
icon!(BOOK_PLUS, "book-plus", "list-add-symbolic");
icon!(UNDO_2, "undo-2", "edit-undo-symbolic");
icon!(REDO_2, "redo-2", "edit-redo-symbolic");
icon!(SCISSORS, "scissors", "edit-cut-symbolic");
icon!(CLIPBOARD_PASTE, "clipboard-paste", "edit-paste-symbolic");
icon!(TRASH_2, "trash-2", "edit-delete-symbolic");
icon!(X, "x", "process-stop-symbolic");
icon!(CIRCLE_STOP, "circle-stop", "process-stop-symbolic");
icon!(LIST_STAR, "list-star", "starred-symbolic");
icon!(SPLIT_RIGHT, "split-right", "view-dual-symbolic");
icon!(ACTIVITY, "activity", "utilities-system-monitor-symbolic");
icon!(REFRESH_CW_OFF, "refresh-cw-off", "view-refresh-symbolic");
icon!(FILE_DOWN, "file-down", "document-save-symbolic");
icon!(PRINTER, "printer", "document-print-symbolic");
icon!(CODE_XML, "code-xml", "text-x-generic-symbolic");
icon!(BUG, "bug", "dialog-information-symbolic");
icon!(PLAY, "play", "media-playback-start-symbolic");
icon!(PAUSE, "pause", "media-playback-pause-symbolic");
icon!(VOLUME_X, "volume-x", "audio-volume-muted-symbolic");
icon!(VOLUME_2, "volume-2", "audio-volume-high-symbolic");
icon!(REPEAT, "repeat", "media-playlist-repeat-symbolic");
icon!(SLIDERS_HORIZONTAL, "sliders-horizontal", "preferences-system-symbolic");
icon!(CHEVRON_RIGHT, "chevron-right", "go-next-symbolic");
icon!(CHEVRON_DOWN, "chevron-down", "pan-down-symbolic");
icon!(PLUS, "plus", "list-add-symbolic");
icon!(CHEVRON_LEFT, "chevron-left", "go-previous-symbolic");
icon!(CHEVRON_UP, "chevron-up", "go-up-symbolic");
icon!(PUZZLE, "puzzle", "application-x-addon-symbolic");
icon!(FOLDER, "folder", "folder-symbolic");
icon!(FILE, "file", "document-open-symbolic");
icon!(ELLIPSIS_VERTICAL, "ellipsis-vertical", "view-more-symbolic");
icon!(CHECK, "check", "object-select-symbolic");
/// The bookmarked star: Lucide's star painted in.
pub const STAR_FILLED: Icon = Icon { id: "star-filled", filled: true, ..STAR };

pub const ALL: &[Icon] = &[ROTATE_CW, ARROW_LEFT, ARROW_RIGHT, STAR_PLUS, STAR, STAR_FILLED, ARROW_DOWN_TO_LINE, MENU, LAYOUT_GRID_CIRCLES, ROTATE_CCW_CLOCK, TRASH, PEN_LINE, SWEPT_BROOM, EXTERNAL_LINK, APP_WINDOW, USERS, PICTURE_IN_PICTURE_2, LINK, LINK_2, TEXT_CURSOR, DOWNLOAD, IMAGE, COPY, SEARCH, TEXT_SELECT, BOOK_PLUS, UNDO_2, REDO_2, SCISSORS, CLIPBOARD_PASTE, TRASH_2, X, CIRCLE_STOP, LIST_STAR, SPLIT_RIGHT, ACTIVITY, REFRESH_CW_OFF, FILE_DOWN, PRINTER, CODE_XML, BUG, PLAY, PAUSE, VOLUME_X, VOLUME_2, REPEAT, SLIDERS_HORIZONTAL, CHEVRON_RIGHT, CHEVRON_LEFT, CHEVRON_DOWN, PLUS, CHEVRON_UP, PUZZLE, FOLDER, FILE, ELLIPSIS_VERTICAL, CHECK];

/// The icon with this Lucide id.
pub fn by_id(id: &str) -> Option<Icon> {
    ALL.iter().find(|i| i.id == id).copied()
}

/// The SVG for `icon` in `color`: Lucide's file with its stroke width and colour set (and the first shape painted for a filled icon).
pub fn render(icon: &Icon, color: &str) -> String {
    let mut svg = icon
        .svg
        .lines()
        .filter(|l| !l.trim_start().starts_with("<!--") && !l.trim_start().starts_with("class=") && !l.trim_start().starts_with("width=") && !l.trim_start().starts_with("height="))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("stroke=\"currentColor\"", &format!("stroke=\"{color}\""))
        .replace("fill=\"currentColor\"", &format!("fill=\"{color}\""))
        .replace("stroke-width=\"2\"", &format!("stroke-width=\"{STROKE}\""))
        .replacen("<svg", &format!("<svg width=\"{SIZE}\" height=\"{SIZE}\""), 1);
    if icon.filled {
        svg = svg.replacen("<path ", &format!("<path fill=\"{color}\" "), 1);
    }
    svg
}

const DARK: &str = "#ebebeb";
const LIGHT: &str = "#363636";

fn relative_luminance(hex: &str) -> f64 {
    let channel = |i| {
        let srgb = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).expect("normalized colour")) / 255.0;
        if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
}

/// True when the light stroke has greater contrast against the supplied tint.
pub fn dark_background(hex: &str) -> bool {
    let crossover = ((relative_luminance(DARK) + 0.05) * (relative_luminance(LIGHT) + 0.05)).sqrt() - 0.05;
    relative_luminance(hex) < crossover
}

pub fn foreground(dark_background: bool) -> &'static str {
    if dark_background { DARK } else { LIGHT }
}

/// WCAG contrast ratio of two normalized `#rrggbb` colours (1.0 to 21.0).
pub fn contrast_ratio(a: &str, b: &str) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn mix_hex(from: &str, to: &str, t: f64) -> String {
    let ch = |h: &str, i: usize| f64::from(u8::from_str_radix(&h[i..i + 2], 16).expect("normalized colour"));
    let m = |i| (ch(from, i) + (ch(to, i) - ch(from, i)) * t).round().clamp(0.0, 255.0) as u8;
    format!("#{:02x}{:02x}{:02x}", m(1), m(3), m(5))
}

/// The least contrast the entry and the selected tab keep against the window colour behind them.
pub const MIN_SURFACE_CONTRAST: f64 = 1.6;

/// A surface drawn on a window colour, with the text that goes on it.
pub struct Surface {
    pub bg: String,
    pub fg: &'static str,
}

/// Text for a surface: the usual light or dark text, or pure white or black where that is what it takes to reach 4.5:1.
fn text_on(surface: &str) -> &'static str {
    let usual = foreground(dark_background(surface));
    if contrast_ratio(surface, usual) >= 4.5 {
        usual
    } else if dark_background(surface) {
        "#ffffff"
    } else {
        "#000000"
    }
}

/// A field (the address bar) or selected-tab surface for a window colour `bg`: the colour mixed toward white or black just far
/// enough to differ from `bg` by `ratio` (WCAG contrast), whichever direction can reach it and leaves the more readable text; the text
/// is light or dark as the surface needs. Libadwaita's own field is a 10 % tint of the text colour, which vanishes on a saturated
/// header (docs/research/chrome-contrast.md).
pub fn surface_on(bg: &str, ratio: f64) -> Surface {
    let mut best: Option<(f64, Surface)> = None;
    for target in ["#ffffff", "#000000"] {
        // The smallest mix (in 1 % steps) that reaches the ratio; none if even 85 % does not.
        let Some(step) = (1..=85).find(|s| contrast_ratio(bg, &mix_hex(bg, target, f64::from(*s) / 100.0)) >= ratio) else { continue };
        let surface = mix_hex(bg, target, f64::from(step) / 100.0);
        let fg = text_on(&surface);
        let text = contrast_ratio(&surface, fg);
        if best.as_ref().is_none_or(|(t, _)| text > *t) {
            best = Some((text, Surface { bg: surface, fg }));
        }
    }
    // Both directions are always reachable for ratio 1.6 except in a corner (mid grey reaches both); fall back to the far pole.
    best.map(|(_, s)| s).unwrap_or_else(|| {
        let target = if dark_background(bg) { "#ffffff" } else { "#000000" };
        let surface = mix_hex(bg, target, 0.85);
        Surface { fg: text_on(&surface), bg: surface }
    })
}

#[cfg(test)]
mod surface_tests {
    use super::*;

    #[test]
    fn surfaces_differ_clearly_and_keep_readable_text() {
        for bg in ["#b000ff", "#ff00ff", "#ffee00", "#0a1a40", "#000000", "#ffffff", "#808080", "#2a6f97", "#61a5c2", "#00ff00", "#ff0000", "#242424"] {
            let s = surface_on(bg, MIN_SURFACE_CONTRAST);
            let c = contrast_ratio(bg, &s.bg);
            assert!(c >= MIN_SURFACE_CONTRAST, "{bg}: surface {} only {c:.2}:1", s.bg);
            let t = contrast_ratio(&s.bg, s.fg);
            assert!(t >= 4.5, "{bg}: text {} on {} only {t:.2}:1", s.fg, s.bg);
        }
    }

    #[test]
    fn surface_sweep_of_the_colour_cube() {
        let mut worst = 99.0f64;
        for r in (0..=255).step_by(51) {
            for g in (0..=255).step_by(51) {
                for b in (0..=255).step_by(51) {
                    let bg = format!("#{r:02x}{g:02x}{b:02x}");
                    let s = surface_on(&bg, MIN_SURFACE_CONTRAST);
                    assert!(contrast_ratio(&bg, &s.bg) >= MIN_SURFACE_CONTRAST - 0.05, "{bg} -> {}", s.bg);
                    worst = worst.min(contrast_ratio(&s.bg, s.fg));
                }
            }
        }
        assert!(worst >= 4.5, "worst text contrast {worst:.2}");
    }

    #[test]
    fn mixing_endpoints() {
        assert_eq!(mix_hex("#102030", "#ffffff", 0.0), "#102030");
        assert_eq!(mix_hex("#102030", "#ffffff", 1.0), "#ffffff");
        assert!((contrast_ratio("#000000", "#ffffff") - 21.0).abs() < 1e-9);
    }
}

thread_local! {
    static INSTALLED: std::cell::OnceCell<bool> = const { std::cell::OnceCell::new() };
    /// Widget, icon, and the window tint override when it sits directly on window chrome.
    static BOUND: RefCell<Vec<(glib::WeakRef<glib::Object>, Icon, Option<bool>)>> = const { RefCell::new(Vec::new()) };
    /// Called when the style changes, for icons that are not an `icon-name` of a widget (a tab's status icon).
    static ON_STYLE: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

/// Write the icon files (once) and let the icon theme find them. False if the files cannot be written.
fn install() -> bool {
    INSTALLED.with(|i| {
        *i.get_or_init(|| {
            let base = glib::user_cache_dir().join("browsah").join("icons");
            let dir = base.join("hicolor").join("scalable").join("actions");
            let wrote = std::fs::create_dir_all(&dir).is_ok() && ALL.iter().all(|i| [("dark", DARK), ("light", LIGHT)].iter().all(|(style, color)| std::fs::write(dir.join(format!("browsah-{}-{style}.svg", i.id)), render(i, color)).is_ok()));
            let Some(display) = gtk::gdk::Display::default() else { return false };
            if wrote {
                gtk::IconTheme::for_display(&display).add_search_path(&base);
                adw::StyleManager::default().connect_dark_notify(|_| refresh());
            }
            wrote
        })
    })
}

/// The icon name for the current style (the stock fallback if the files could not be written).
pub fn name(icon: &Icon) -> String {
    name_for_background(icon, adw::StyleManager::default().is_dark())
}

/// The icon variant for a known background, independent of the desktop appearance.
pub fn name_for_background(icon: &Icon, dark_background: bool) -> String {
    if install() {
        format!("browsah-{}-{}", icon.id, if dark_background { "dark" } else { "light" })
    } else {
        icon.fallback.to_owned()
    }
}

/// Run `f` whenever the style (dark or light) changes, to set an icon that `bind` cannot (it only sets a widget's `icon-name`).
pub fn on_style_change(f: impl Fn() + 'static) {
    install();
    ON_STYLE.with(|h| h.borrow_mut().push(Rc::new(f)));
}

fn refresh() {
    let hooks: Vec<Rc<dyn Fn()>> = ON_STYLE.with(|h| h.borrow().clone());
    for h in hooks {
        h();
    }
    BOUND.with(|b| {
        let mut b = b.borrow_mut();
        b.retain(|(w, _, _)| w.upgrade().is_some());
        for (w, icon, background) in b.iter() {
            if let Some(w) = w.upgrade() {
                w.set_property("icon-name", bound_name(icon, *background));
            }
        }
    });
}

fn bound_name(icon: &Icon, background: Option<bool>) -> String {
    background.map_or_else(|| name(icon), |dark| name_for_background(icon, dark))
}

/// Whether `widget` is part of the window chrome: inside one of `roots` (the header bar, the tab bar) and not inside a popover, which has its
/// own surface colours.
fn within_chrome(widget: &glib::Object, roots: &[gtk::Widget]) -> bool {
    let mut current = widget.downcast_ref::<gtk::Widget>().cloned();
    while let Some(w) = current {
        if w.is::<gtk::Popover>() {
            return false;
        }
        if roots.iter().any(|r| *r == w) {
            return true;
        }
        current = w.parent();
    }
    false
}

/// Set the tint override for **every** icon bound inside `roots` (the window's header bar and tab bar). Do not list buttons by hand: a button
/// added to the chrome later (the split button, the bookmarks menu) was missed that way and showed a light icon on a light tint.
/// Popovers use their own surface colours and are left alone.
pub fn set_chrome_background(roots: &[gtk::Widget], dark: bool) {
    BOUND.with(|bindings| {
        for (weak, icon, background) in bindings.borrow_mut().iter_mut() {
            if let Some(widget) = weak.upgrade().filter(|w| within_chrome(w, roots)) {
                *background = Some(dark);
                widget.set_property("icon-name", name_for_background(icon, dark));
            }
        }
    });
}

/// The icons bound inside `roots` and whether each has a tint override (for the self-test: on a tinted window every one must).
pub fn chrome_icons(roots: &[gtk::Widget]) -> Vec<(&'static str, Option<bool>)> {
    BOUND.with(|bindings| bindings.borrow().iter().filter(|(w, _, _)| w.upgrade().is_some_and(|w| within_chrome(&w, roots))).map(|(_, icon, background)| (icon.id, *background)).collect())
}

/// Bind an icon to a widget, preserving its background when the icon changes.
pub fn bind(widget: &impl IsA<glib::Object>, icon: Icon) {
    let object: glib::Object = widget.clone().upcast();
    BOUND.with(|bindings| {
        let mut bindings = bindings.borrow_mut();
        bindings.retain(|(widget, _, _)| widget.upgrade().is_some());
        if let Some((_, current, background)) = bindings.iter_mut().find(|(widget, _, _)| widget.upgrade().as_ref() == Some(&object)) {
            *current = icon;
            object.set_property("icon-name", bound_name(&icon, *background));
        } else {
            object.set_property("icon-name", name(&icon));
            bindings.push((object.downgrade(), icon, None));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_16_px_times_the_text_scaling_factor() {
        assert_eq!(px_for_scale(1.0), 16);
        assert_eq!(px_for_scale(1.25), 20);
        assert_eq!(px_for_scale(1.5), 24);
        assert_eq!(px_for_scale(1.1), 18);
        assert_eq!(px_for_scale(0.0), 16);
        assert_eq!(px_for_scale(f64::NAN), 16);
        assert_eq!(px_for_scale(10.0), 48);
        assert_eq!(scale_from_xft_dpi(96 * 1024), 1.0);
        assert_eq!(scale_from_xft_dpi(120 * 1024), 1.25);
        assert_eq!(scale_from_xft_dpi(-1), 1.0);
    }

    #[test]
    fn an_icon_is_drawn_on_the_24px_grid_with_the_2_stroke_in_the_given_colour() {
        let svg = render(&ROTATE_CW, "#abcdef");
        assert!(svg.contains("stroke=\"#abcdef\"") && svg.contains(&format!("stroke-width=\"{STROKE}\"")) && svg.contains("width=\"24\" height=\"24\""), "{svg}");
        assert_eq!(format!("{STROKE}"), "2");
        assert!(!svg.contains("currentColor") && !svg.contains("<!--"), "{svg}");
        assert_eq!(svg.matches("<svg").count(), 1);
    }

    #[test]
    fn every_icon_has_its_file_and_a_unique_id() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons/lucide");
        let mut seen = std::collections::HashSet::new();
        for i in ALL {
            assert!(seen.insert(i.id), "{} twice", i.id);
            let file = i.id.strip_suffix("-filled").unwrap_or(i.id);
            assert!(dir.join(format!("{file}.svg")).is_file(), "{file}.svg");
            assert_eq!(by_id(i.id).map(|x| x.id), Some(i.id));
        }
    }

    #[test]
    fn the_stop_icon_has_a_filled_square_in_a_stroked_circle() {
        let svg = render(&CIRCLE_STOP, "#abcdef");
        assert!(svg.contains("<rect") && svg.contains("fill=\"#abcdef\"") && !svg.contains("currentColor"), "{svg}");
        assert_eq!(svg.matches("fill=\"#abcdef\"").count(), 1, "only the square is filled: {svg}");
    }

    #[test]
    fn the_bookmarks_icon_is_a_list_with_one_filled_star() {
        let svg = render(&LIST_STAR, "#abcdef");
        assert_eq!(svg.matches("fill=\"#abcdef\"").count(), 1, "only the star is filled: {svg}");
        assert!(svg.contains("M21 5H3") && !svg.contains("currentColor"), "{svg}");
    }

    #[test]
    fn the_split_icon_is_two_columns_with_a_filled_block_and_the_same_stroke_as_the_rest() {
        let svg = render(&SPLIT_RIGHT, "#abcdef");
        assert!(svg.contains("stroke=\"#abcdef\"") && svg.contains(&format!("stroke-width=\"{STROKE}\"")) && !svg.contains("transform") && !svg.contains("currentColor"), "{svg}");
        assert_eq!(svg.matches("fill=\"#abcdef\"").count(), 1, "only the block in the right pane is filled: {svg}");
    }

    #[test]
    fn the_filled_star_is_the_star_painted_in() {
        let plain = render(&STAR, "#fff");
        let filled = render(&STAR_FILLED, "#fff");
        assert!(!plain.contains("fill=\"#fff\""));
        assert_eq!(filled.matches("fill=\"#fff\"").count(), 1, "{filled}");
        assert!(filled.contains("stroke=\"#fff\"") && filled.contains("<path fill=\"#fff\""), "{filled}");
    }

    #[test]
    fn every_icon_is_valid_svg_text_with_paths() {
        for i in ALL {
            let svg = render(i, "#000");
            assert!(svg.trim_start().starts_with("<svg") && svg.trim_end().ends_with("</svg>") && svg.contains("<path") || svg.contains("<circle") || svg.contains("<rect"), "{}", i.id);
        }
    }
}
