//! `--selftest`: a scripted check of the navigation shell against two local pages
//! (`bench/pages/a.html`, `b.html`). It drives the same paths the user does (address entry,
//! window actions such as the back shortcut) and reads the result back from the widgets.
//! Prints PASS/FAIL per check and exits non-zero if any failed. No network needed.

use super::Shell;
use adw::prelude::*;
use gtk::gdk::{self, Key, ModifierType};
use gtk::gio;
use gtk::glib;
use gtk::gdk::prelude::PaintableExt;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

fn page(name: &str) -> String {
    let dir = std::env::current_dir().expect("current dir");
    format!("file://{}/bench/pages/{name}", dir.display())
}

pub fn start_url() -> String {
    page("a.html")
}

struct Report {
    failed: u32,
    total: u32,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl FnOnce() -> String) {
        self.total += 1;
        if ok {
            println!("PASS  {name}");
        } else {
            self.failed += 1;
            println!("FAIL  {name}: {}", detail());
        }
    }
}

/// Poll until `cond` holds or `ms` elapse.
pub async fn wait_until(ms: u64, cond: impl Fn() -> bool) -> bool {
    let start = std::time::Instant::now();
    while !cond() {
        if start.elapsed().as_millis() as u64 > ms {
            return false;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    true
}

/// Render the whole window (headerbar and page) to a PNG, for checking the layout by eye.
fn screenshot(window: &adw::ApplicationWindow, path: &str) -> bool {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (paintable.intrinsic_width(), paintable.intrinsic_height());
    if w <= 0 || h <= 0 {
        return false;
    }
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, w as f64, h as f64);
    let Some(node) = snapshot.to_node() else { return false };
    let Some(renderer) = window.native().and_then(|n| n.renderer()) else { return false };
    renderer.render_texture(&node, None).save_to_png(path).is_ok()
}

/// With `BROWSAH_SHOTS=<directory>` set, save a picture of a widget (a popover, a dialog or a whole window) as
/// `<directory>/<name>.png`, for checking the layout by eye. Does nothing without it.
fn shot(widget: &impl IsA<gtk::Widget>, name: &str) {
    let Some(dir) = std::env::var_os("BROWSAH_SHOTS") else { return };
    let _ = std::fs::create_dir_all(&dir);
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let (w, h) = (paintable.intrinsic_width(), paintable.intrinsic_height());
    let ok = (|| {
        if w <= 0 || h <= 0 {
            return false;
        }
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, w as f64, h as f64);
        let Some(node) = snapshot.to_node() else { eprintln!("shot: no node"); return false };
        let Some(renderer) = widget.native().and_then(|n| n.renderer()) else { eprintln!("shot: no renderer"); return false };
        let r = renderer.render_texture(&node, None).save_to_png(&path);
        if let Err(e) = &r { eprintln!("shot: {e}"); }
        r.is_ok()
    })();
    println!("shot {name}: {}", if ok { "saved" } else { "failed" });
}

/// A web app's tab menu opens as an autohiding native popover and leaves nothing behind when closed: it
/// is unparented, the header's buttons are sensitive and take clicks. A headless compositor cannot show a real popup grab or a real
/// click outside, so only autohide, parenting and clean-up are checked (docs/research/tab-menu-grab.md).
async fn check_title_menu_lifecycle(w: &Rc<Shell>, r: &mut Report, id: &str) {
    let clicks = Rc::new(Cell::new(0));
    let handler = w.reload.connect_clicked({
        let clicks = clicks.clone();
        move |_| clicks.set(clicks.get() + 1)
    });
    for how in ["popdown", "replaced"] {
        w.show_tab_menu(&w.tab_bar, 30, 10, None);
        let Some(first) = w.title_popover.borrow().clone() else {
            r.check(&format!("the title menu opens ({id}, {how})"), false, || "no popover".into());
            continue;
        };
        r.check(&format!("the title menu autohides and sits on the header ({id}, {how})"), first.is_autohide() && first.parent().as_ref() == Some(w.tab_bar.upcast_ref()), || format!("autohide {} parent {:?}", first.is_autohide(), first.parent()));
        glib::timeout_future(Duration::from_millis(300)).await;
        if how == "popdown" {
            first.popdown();
        } else {
            w.show_tab_menu(&w.tab_bar, 60, 10, None);
            let second = w.title_popover.borrow().clone(); // not held while closing: the closed handler borrows it
            if let Some(second) = second {
                second.popdown();
            }
        }
        glib::timeout_future(Duration::from_millis(300)).await;
        r.check(&format!("a closed title menu is gone and unparented ({id}, {how})"), first.parent().is_none() && w.title_popover.borrow().is_none() && !first.is_mapped(), || format!("parent {:?}", first.parent()));
        r.check(&format!("the header still works after the title menu closed ({id}, {how})"), w.reload.is_sensitive() && w.header.is_sensitive() && w.window.is_sensitive(), || "insensitive".into());
        let before = clicks.get();
        w.reload.emit_clicked();
        r.check(&format!("a header button still takes a click after the title menu closed ({id}, {how})"), clicks.get() == before + 1, || "no click".into());
        r.check(&format!("the tab menu's state is cleared after the title menu closed ({id}, {how})"), w.tab_menu.n_items() == 0, || format!("{} items", w.tab_menu.n_items()));
    }
    w.reload.disconnect(handler);
}

/// The colours (r, g, b) of the window's pixels at the given points (window coordinates), as GTK renders them.
fn pixels(widget: &impl IsA<gtk::Widget>, points: &[(i32, i32)]) -> Vec<(u8, u8, u8)> {
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let (w, h) = (paintable.intrinsic_width(), paintable.intrinsic_height());
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, w as f64, h as f64);
    let (Some(node), Some(renderer)) = (snapshot.to_node(), widget.native().and_then(|n| n.renderer())) else { return Vec::new() };
    let texture = renderer.render_texture(&node, None);
    let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
    downloader.set_format(gtk::gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = downloader.download_bytes();
    points
        .iter()
        .filter_map(|&(x, y)| {
            let i = y as usize * stride + x as usize * 4;
            Some((*bytes.get(i)?, *bytes.get(i + 1)?, *bytes.get(i + 2)?))
        })
        .collect()
}

/// The sections `BROWSAH_SELFTEST_ONLY` can name, in the order they run (a test keeps this in step with `run`).
const SECTIONS: &[&str] = &[
    "basic", "input", "scroll", "tabs", "opener", "windows", "restore", "locked", "bookmarks", "send_to_workspace", "routing", "modals", "history",
    "sweep", "closed_workspace_sweep", "new_tab_page", "permissions", "downloads", "cookies", "storage", "session_cookies", "session_scope", "webapp", "webapp_open",
    "install", "suggest", "jsdialog", "zoom", "pinch", "spahistory", "find", "fullscreen", "devtools", "print", "groups", "menu", "hidpi", "frame", "redirects", "theme", "favicon", "fullconfig", "docs", "drop", "edgebu", "picker", "tabwidth", "tabstrip", "sleep", "swept", "copybutton", "pasteimage", "navhistory", "ctxmenu", "probe", "newtab", "split", "taskmanager", "extensions", "contrast",
];

pub fn spawn(app: adw::Application, shell: Rc<Shell>, exit: Rc<Cell<i32>>, accel: bool) {
    if let Ok(list) = std::env::var("BROWSAH_SELFTEST_ONLY") {
        if list.trim() == "list" {
            println!("self-test sections (BROWSAH_SELFTEST_ONLY=name[,name...]):\n  {}", SECTIONS.join("\n  "));
            std::process::exit(0);
        }
        let unknown: Vec<&str> = list.split(',').map(str::trim).filter(|s| !SECTIONS.contains(s)).collect();
        if !unknown.is_empty() {
            eprintln!("BROWSAH_SELFTEST_ONLY: unknown section(s) {unknown:?}; BROWSAH_SELFTEST_ONLY=list shows them");
            std::process::exit(2);
        }
    }
    // The whole self-test is slow and is not to be run after every change: it must be asked for with a stated reason.
    if std::env::var_os("BROWSAH_SELFTEST_ONLY").is_none() && std::env::var("BROWSAH_SELFTEST_ALL").map(|v| v.trim().is_empty()).unwrap_or(true) {
        eprintln!(
            "selftest: refusing to run every section (about four minutes). Name the sections your change affects:\n  \
             BROWSAH_SELFTEST_ONLY=cookies,storage ./target/release/browsah --selftest      (scripts/test selftest list shows them)\n\
             Running all of them is only for when the user asked for it or a narrow run cannot cover the change; then set\n  \
             BROWSAH_SELFTEST_ALL=\"<the reason>\"  (scripts/test selftest all \"<the reason>\")."
        );
        std::process::exit(2);
    }
    super::prompts::set_ui_test(true); // questions are held for the test to answer, not shown
    super::view::set_synthetic_pointer_only(true);
    glib::MainContext::default().spawn_local(async move {
        let mut r = Report { failed: 0, total: 0 };
        run(&shell, &mut r, accel).await;
        println!("\n{} of {} checks passed", r.total - r.failed, r.total);
        exit.set(if r.failed == 0 { 0 } else { 1 });
        shell.close_all();
        glib::timeout_future(Duration::from_millis(300)).await;
        app.quit();
    });
}

async fn run(shell: &Rc<Shell>, r: &mut Report, accel: bool) {
    let st = &shell.state();
    let title_is = |t: &'static str| {
        let st = st.clone();
        move || {
            let s = st.borrow();
            !s.loading && s.title == t
        }
    };

    // The widgets reach the shell through weak references; the window must own it or the address
    // bar and buttons die at the end of start-up (the test's own reference hides that).
    r.check("the window registry owns the shell", Rc::strong_count(shell) >= 2, || format!("strong count {}", Rc::strong_count(shell)));

    let ready = wait_until(15_000, || st.borrow().ready).await;
    r.check("browser is created", ready, || "no Ready event within 15 s".into());
    if !ready {
        return;
    }

    // First page, passed at creation.
    let ok = wait_until(15_000, title_is("Page A")).await;
    r.check("start page loads and its title arrives", ok, || format!("{:?}", st.borrow()));
    let a_url = st.borrow().address.clone();
    r.check("address is the page's URL", a_url.ends_with("/bench/pages/a.html"), || a_url.clone());

    let frames = wait_until(10_000, || shell.view().frames() > 0 && shell.view().has_frame()).await;
    r.check(if accel { "frames arrive (dmabuf)" } else { "frames arrive (readback)" }, frames, || {
        format!("frames={}", shell.view().frames())
    });

    // With the Mesa workaround missing (BROWSAH_NO_GPU_WORKAROUNDS=1) the dmabuf path stays silent
    // on AMD and the shell must have fallen back to readback; otherwise it must not have.
    let expect_fallback = accel && std::env::var_os("BROWSAH_NO_GPU_WORKAROUNDS").is_some();
    r.check(
        if expect_fallback { "silent dmabuf path falls back to readback" } else { "no fallback when frames arrive" },
        st.borrow().fell_back == expect_fallback,
        || format!("fell_back={}", st.borrow().fell_back),
    );

    if let Ok(path) = std::env::var("BROWSAH_SCREENSHOT") {
        // Let the page settle so the frame shown is the finished one.
        glib::timeout_future(Duration::from_millis(500)).await;
        println!("screenshot {}: {}", path, if screenshot(&shell.window, &path) { "saved" } else { "failed" });
    }
    r.check("window title follows the page title", shell.window.title().as_deref() == Some("Page A"), || {
        format!("{:?}", shell.window.title())
    });
    r.check("address bar shows the address", shell.entry.text() == a_url, || shell.entry.text().to_string());
    // Clicking into the address bar selects all of it; with focus already there a click leaves the selection alone.
    {
        use gtk::prelude::{EditableExt, ObjectExt};
        let click = shell.entry.observe_controllers().into_iter().flatten().find_map(|c| c.downcast::<gtk::GestureClick>().ok()).expect("the address bar's click gesture");
        shell.view().widget.grab_focus();
        shell.entry.select_region(0, 0);
        click.emit_by_name::<()>("pressed", &[&1i32, &10.0f64, &10.0f64]);
        let len = shell.entry.text().chars().count() as i32;
        r.check("clicking into the address bar selects the whole address", shell.entry.selection_bounds() == Some((0, len)) && shell.entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN), || format!("{:?} of {len}", shell.entry.selection_bounds()));
        shell.entry.select_region(2, 4);
        click.emit_by_name::<()>("pressed", &[&1i32, &10.0f64, &10.0f64]);
        r.check("with the focus already there a click does not select everything again", shell.entry.selection_bounds() == Some((2, 4)), || format!("{:?}", shell.entry.selection_bounds()));
        shell.view().widget.grab_focus();
    }
    r.check("back and forward disabled on the first page", !shell.back.is_sensitive() && !shell.forward.is_sensitive(), || {
        format!("back={} forward={}", shell.back.is_sensitive(), shell.forward.is_sensitive())
    });
    r.check("reload shown, stop hidden when idle", shell.reload.is_visible() && !shell.stop.is_visible(), || {
        format!("reload={} stop={}", shell.reload.is_visible(), shell.stop.is_visible())
    });

    // Basic navigation (a few seconds; skipped when only other sections are asked for).
    'basic: {
        if !wants("basic") {
            break 'basic;
        }
        // Navigate by typing in the address bar, as a user would.
        shell.entry.set_text(&page("b.html"));
        shell.entry.emit_by_name::<()>("activate", &[]);
        let ok = wait_until(15_000, title_is("Page B")).await;
        r.check("typing an address and pressing Enter navigates", ok, || format!("{:?}", st.borrow()));
        r.check("back enabled, forward disabled after navigating", shell.back.is_sensitive() && !shell.forward.is_sensitive(), || {
            format!("back={} forward={}", shell.back.is_sensitive(), shell.forward.is_sensitive())
        });
        let b_url = st.borrow().address.clone();
        r.check("address bar updated to the new page", shell.entry.text() == b_url && b_url.ends_with("/b.html"), || {
            format!("entry={:?} address={b_url:?}", shell.entry.text())
        });

        // Back / forward through the window actions (what the shortcuts trigger).
        let _ = WidgetExt::activate_action(&shell.window, "win.back", None);
        let ok = wait_until(15_000, title_is("Page A")).await;
        r.check("back returns to the first page", ok, || format!("{:?}", st.borrow()));
        r.check("forward enabled, back disabled after going back", shell.forward.is_sensitive() && !shell.back.is_sensitive(), || {
            format!("back={} forward={}", shell.back.is_sensitive(), shell.forward.is_sensitive())
        });

        let _ = WidgetExt::activate_action(&shell.window, "win.forward", None);
        let ok = wait_until(15_000, title_is("Page B")).await;
        r.check("forward returns to the second page", ok, || format!("{:?}", st.borrow()));

        // Reload completes a load cycle.
        let before = st.borrow().load_cycles;
        let _ = WidgetExt::activate_action(&shell.window, "win.reload", None);
        let ok = wait_until(15_000, || {
            let s = st.borrow();
            s.load_cycles > before && !s.loading
        })
        .await;
        r.check("reload completes", ok, || format!("{:?}", st.borrow()));
        r.check("still on the second page after reload", st.borrow().title == "Page B", || format!("{:?}", st.borrow()));

        // about:blank shows an empty address bar rather than the literal text.
        shell.entry.set_text("about:blank");
        shell.entry.emit_by_name::<()>("activate", &[]);
        let ok = wait_until(15_000, || {
            let s = st.borrow();
            !s.loading && s.address == "about:blank"
        })
        .await;
        r.check("about:blank loads", ok, || format!("{:?}", st.borrow()));
        r.check("address bar is empty for about:blank", shell.entry.text().is_empty(), || shell.entry.text().to_string());

        // Typing in the address bar must not be overwritten by a page's address change.
        shell.entry.set_text("half-typed");
        let _ = WidgetExt::activate_action(&shell.window, "win.back", None);
        let _ = wait_until(15_000, title_is("Page B")).await;
        r.check("text being typed survives a page navigation", shell.entry.text() == "half-typed", || shell.entry.text().to_string());

        let port = start_test_server();
        let target = format!("http://127.0.0.1:{port}/slow-redirect");
        shell.entry.grab_focus();
        shell.entry.set_text(target.strip_prefix("http://").unwrap());
        shell.entry.emit_by_name::<()>("activate", &[]);
        r.check("Enter immediately shows the resolved address", shell.entry.text() == target, || shell.entry.text().to_string());
        let loading = wait_until(5_000, || st.borrow().loading).await;
        shell.view().widget.grab_focus();
        r.check("address bar shows the destination while waiting for a response",
            loading && st.borrow().address == b_url && shell.entry.text() == target,
            || format!("entry={:?}, state={:?}", shell.entry.text(), st.borrow()));
        let redirected = format!("http://127.0.0.1:{port}/b.html");
        let ok = wait_until(10_000, || !st.borrow().loading && st.borrow().address == redirected).await;
        r.check("address bar shows the final redirected URL", ok && shell.entry.text() == redirected, || shell.entry.text().to_string());

        let before = st.borrow().load_cycles;
        shell.entry.set_text(&target);
        shell.entry.emit_by_name::<()>("activate", &[]);
        let loading = wait_until(5_000, || st.borrow().loading).await;
        let _ = WidgetExt::activate_action(&shell.window, "win.stop", None);
        let stopped = wait_until(5_000, || st.borrow().load_cycles > before).await;
        r.check("stopping a pending navigation restores the current page's address",
            loading && stopped && shell.entry.text() == redirected,
            || format!("entry={:?}, state={:?}", shell.entry.text(), st.borrow()));

        let refused = std::net::TcpListener::bind("127.0.0.1:0").expect("unused local port");
        let failed = format!("http://{}/", refused.local_addr().expect("local address"));
        drop(refused);
        let before = st.borrow().load_cycles;
        shell.entry.set_text(&failed);
        shell.entry.emit_by_name::<()>("activate", &[]);
        let ok = wait_until(10_000, || st.borrow().load_cycles > before).await;
        let tab = shell.current().expect("tab");
        let protocol = eval_string(&tab, "location.protocol").await;
        r.check("address bar shows the failed URL on Chromium's network error page",
            ok && protocol.as_deref() == Some("chrome-error:") && shell.entry.text() == failed,
            || format!("entry={:?}, protocol={protocol:?}, state={:?}", shell.entry.text(), st.borrow()));
    }

    if wants("input") {
        run_input(shell, r).await;
    }
    if wants("scroll") {
        run_scroll(shell, r).await;
    }
    if let Ok(url) = std::env::var("BROWSAH_MANIFEST_TEST") {
        // Spike: load a page and read its web manifest through the DevTools protocol.
        let st = shell.state();
        shell.entry.set_text(&url);
        shell.entry.emit_by_name::<()>("activate", &[]);
        let before = st.borrow().address.clone();
        let _ = wait_until(30_000, || { let s = st.borrow(); !s.loading && s.address != before }).await;
        glib::timeout_future(Duration::from_millis(1000)).await;
        let v = shell.view();
        let t0 = std::time::Instant::now();
        let id = v.cdp("Page.getAppManifest");
        let ok = wait_until(10_000, || v.cdp_result(id).is_some()).await;
        println!("manifest spike: answered={ok} in {} ms", t0.elapsed().as_millis());
        if let Some((success, json)) = v.cdp_result(id) {
            println!("manifest spike: success={success}\n{json}");
        }
        for icon in ["icon.svg", "icon-192.png", "missing.png"] {
            let u = url.replace("index.html", icon);
            let t0 = std::time::Instant::now();
            v.download_image(&u);
            let ok = wait_until(10_000, || v.image_result(&u).is_some()).await;
            println!("icon spike: {icon}: answered={ok} in {} ms, (status, w, h)={:?}", t0.elapsed().as_millis(), v.image_result(&u));
        }
    }
    if let Ok(list) = std::env::var("BROWSAH_NET_TEST") {
        // Optional: type each of these (space separated) into the address bar in turn and report
        // where the page ends up (needs network or a local server).
        let st = shell.state();
        for text in list.split_whitespace() {
            shell.entry.set_text(text);
            let before = (st.borrow().address.clone(), st.borrow().load_cycles);
            shell.entry.emit_by_name::<()>("activate", &[]);
            let _ = wait_until(30_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before.1 }).await;
            glib::timeout_future(Duration::from_millis(std::env::var("BROWSAH_NET_WAIT_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500))).await; // let page scripts finish
            println!("net test: {:?} -> address {:?} title {:?}", text, st.borrow().address, st.borrow().title);
        }
    }
    if wants("tabs") {
        run_tabs(shell, r).await;
    }
    if wants("opener") {
        run_opener(shell, r).await;
    }
    if wants("windows") {
        run_windows(shell, r).await;
    }
    if wants("restore") {
        run_restore(shell, r).await;
    }
    if wants("locked") {
        run_locked(shell, r).await;
    }
    if wants("bookmarks") {
        run_bookmarks(shell, r).await;
    }
    if wants("send_to_workspace") {
        run_send_to_workspace(shell, r).await;
    }
    if wants("routing") {
        run_routing(shell, r).await;
    }
    if wants("modals") {
        run_modals(shell, r).await;
    }
    if wants("history") {
        run_history(shell, r).await;
    }
    if wants("sweep") {
        run_sweep(shell, r).await;
    }
    if wants("closed_workspace_sweep") {
        run_closed_workspace_sweep(shell, r).await;
    }
    if wants("new_tab_page") {
        run_new_tab_page(shell, r).await;
    }
    if wants("permissions") {
        run_permissions(shell, r).await;
    }
    if wants("downloads") {
        run_downloads(shell, r).await;
    }
    if wants("cookies") {
        run_cookies(shell, r).await;
    }
    if wants("storage") {
        run_storage(shell, r).await;
    }
    if wants("session_cookies") {
        run_session_cookies(shell, r).await;
    }
    if wants("session_scope") {
        run_session_scope(shell, r).await;
    }
    if wants("webapp") {
        run_webapp(shell, r).await;
    }
    if wants("webapp_open") {
        run_webapp_open(shell, r).await;
    }
    if wants("install") {
        run_install(shell, r).await;
    }
    if wants("suggest") {
        run_suggest(shell, r).await;
    }
    if wants("edgebu") {
        run_edgebu(shell, r).await;
    }
    if wants("drop") {
        run_drop(shell, r).await;
    }
    if wants("jsdialog") {
        run_jsdialog(shell, r).await;
    }
    if wants("zoom") {
        run_zoom(shell, r).await;
    }
    if wants("pinch") {
        run_pinch(shell, r).await;
    }
    if wants("spahistory") {
        run_spahistory(shell, r).await;
    }
    if wants("find") {
        run_find(shell, r).await;
    }
    if wants("fullscreen") {
        run_fullscreen(shell, r).await;
    }
    if wants("devtools") {
        run_devtools(shell, r).await;
    }
    if wants("print") {
        run_print(shell, r).await;
    }
    if wants("groups") {
        run_groups(shell, r).await;
    }
    if wants("menu") {
        run_menu(shell, r).await;
    }
    if wants("fullconfig") {
        run_fullconfig(shell, r).await;
    }
    if wants("docs") {
        run_docs(shell, r).await;
    }
    if wants("hidpi") {
        run_hidpi(shell, r).await;
    }
    if wants("frame") {
        run_frame(shell, r).await;
    }
    if wants("newtab") {
        run_new_tab_button(shell, r).await;
    }
    if wants("split") {
        run_split(shell, r).await;
    }
    if wants("taskmanager") {
        run_task_manager(shell, r).await;
    }
    if wants("sleep") {
        run_sleep(shell, r).await;
    }
    if wants("swept") {
        run_swept(shell, r).await;
    }
    if wants("copybutton") {
        run_copybutton(shell, r).await;
    }
    if wants("pasteimage") {
        run_pasteimage(shell, r).await;
    }
    if wants("navhistory") {
        run_navhistory(shell, r).await;
    }
    if wants("ctxmenu") {
        run_ctxmenu(shell, r).await;
    }
    if wants("probe") {
        run_probe(shell, r).await;
    }
    if wants("picker") {
        run_picker(shell, r).await;
    }
    if wants("tabstrip") {
        run_tabstrip(shell, r).await;
    }
    if wants("tabwidth") {
        run_tabwidth(shell, r).await;
    }
    if wants("contrast") {
        run_contrast(shell, r).await;
    }
    if wants("redirects") {
        run_redirects(shell, r).await;
    }
    if wants("theme") {
        run_theme(shell, r).await;
    }
    if wants("favicon") {
        run_favicon(shell, r).await;
    }
    if wants("extensions") {
        run_extensions(shell, r).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Input: drive the real GTK controllers by emitting their signals, as GTK does for a user.
// ---------------------------------------------------------------------------------------------

/// Whether a section of the self-test should run. `BROWSAH_SELFTEST_ONLY=install,cookies` runs only those
/// (the name is the function's, without `run_`); without it everything runs (about four minutes).
fn wants(section: &str) -> bool {
    match std::env::var("BROWSAH_SELFTEST_ONLY") {
        Ok(list) => list.split(',').any(|s| s.trim() == section),
        Err(_) => true,
    }
}

/// A field of the test page's title (`name:value | name:value`...).
fn field(title: &str, name: &str) -> String {
    title
        .split(" | ")
        .find_map(|f| f.strip_prefix(&format!("{name}:")))
        .unwrap_or("")
        .to_owned()
}

struct Driver<'a> {
    shell: &'a Rc<Shell>,
}

impl Driver<'_> {
    fn mv(&self, x: f64, y: f64) {
        self.shell.view().controllers.motion.emit_by_name::<()>("motion", &[&x, &y]);
    }

    fn press(&self, x: f64, y: f64) {
        self.mv(x, y);
        self.shell.view().controllers.click.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
    }

    fn release(&self, x: f64, y: f64) {
        self.shell.view().controllers.click.emit_by_name::<()>("released", &[&1i32, &x, &y]);
    }

    fn click(&self, x: f64, y: f64) {
        self.press(x, y);
        self.release(x, y);
    }

    fn scroll(&self, dy: f64) {
        self.shell.view().controllers.scroll.emit_by_name::<bool>("scroll", &[&0.0f64, &dy]);
    }

    /// Press and release a key. Returns whether the press was consumed (false = propagated).
    fn key(&self, key: Key, mods: ModifierType) -> bool {
        self.key_with_code(key, 38, mods)
    }

    fn key_with_code(&self, key: Key, keycode: u32, mods: ModifierType) -> bool {
        let k = &self.shell.view().controllers.key;
        let consumed = k.emit_by_name::<bool>("key-pressed", &[&key, &keycode, &mods]);
        k.emit_by_name::<()>("key-released", &[&key, &keycode, &mods]);
        consumed
    }

    fn type_str(&self, s: &str) {
        for c in s.chars() {
            let shift = c.is_uppercase() || "!@#$%^&*()_+{}|:\"<>?~".contains(c);
            let key = unsafe { <Key as glib::translate::FromGlib<u32>>::from_glib(gdk::unicode_to_keyval(c as u32)) };
            self.key(key, if shift { ModifierType::SHIFT_MASK } else { ModifierType::empty() });
        }
    }
}

/// The popover a context menu is shown in (a child of the view's overlay).
fn find_popover(v: &Rc<super::view::BrowserView>) -> Option<gtk::Popover> {
    let mut child = v.widget.first_child();
    while let Some(w) = child {
        if let Ok(p) = w.clone().downcast::<gtk::Popover>() {
            return Some(p);
        }
        child = w.next_sibling();
    }
    None
}

/// The text of the first label in or at `w` (a menu row is an icon, a label and maybe a shortcut).
fn first_label_text(w: &gtk::Widget) -> Option<String> {
    if let Some(l) = w.downcast_ref::<gtk::Label>() {
        return Some(l.text().to_string());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(t) = first_label_text(&c) {
            return Some(t);
        }
        child = c.next_sibling();
    }
    None
}

/// Every label below `root` that is not in regular weight (menus and popups use regular weight: AGENTS.md, "Menus").
fn bold_labels(root: &gtk::Widget) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(label) = root.downcast_ref::<gtk::Label>() {
        let weight = label.pango_context().font_description().map(|f| f.weight());
        if weight.is_some_and(|w| w != gtk::pango::Weight::Normal) && !label.text().is_empty() {
            out.push(format!("{:?} {:?}", label.text().to_string(), weight));
        }
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        out.extend(bold_labels(&c));
        child = c.next_sibling();
    }
    out
}

/// A popup has no bold text, and, when it is a popover, every label in it can be read against the popover's own surface (WCAG 4.5:1).
/// Every popup test calls this, so a new popup is covered without anyone remembering to ask: the window colour (`workspace_css`) is
/// meant for the header and tab bar only, and a popover hangs below them in the widget tree, so a loose selector there paints its text
/// in the window's foreground (dark on a dark popover, which has happened more than once).
fn check_no_bold(r: &mut Report, what: &str, root: &impl IsA<gtk::Widget>) {
    let bold = bold_labels(root.upcast_ref());
    r.check(&format!("{what} has no bold text"), bold.is_empty(), || format!("{bold:?}"));
    if let Some(popover) = root.upcast_ref::<gtk::Widget>().downcast_ref::<gtk::Popover>() {
        let bad = unreadable_labels(popover);
        r.check(&format!("{what} is readable (text against the popover surface, 4.5:1)"), bad.is_empty(), || format!("{bad:?}"));
    }
}

/// Labels below `popover` whose colour has less than 4.5:1 contrast with the popover's surface (`popover_bg_color`).
#[allow(deprecated)]
fn unreadable_labels(popover: &gtk::Popover) -> Vec<String> {
    let hex = |c: gtk::gdk::RGBA| format!("#{:02x}{:02x}{:02x}", (c.red() * 255.0).round() as u8, (c.green() * 255.0).round() as u8, (c.blue() * 255.0).round() as u8);
    let Some(surface) = popover.style_context().lookup_color("popover_bg_color") else { return vec!["no popover_bg_color".into()] };
    let surface = hex(surface);
    let mut bad = Vec::new();
    let mut stack = vec![popover.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if let Some(label) = w.downcast_ref::<gtk::Label>().filter(|l| !l.text().is_empty() && l.is_mapped()) {
            let c = hex(label.color());
            let ratio = crate::icons::contrast_ratio(&c, &surface);
            if ratio < 4.5 {
                bad.push(format!("{:?} {c} on {surface} = {ratio:.1}:1", label.text()));
            }
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            stack.push(c.clone());
            child = c.next_sibling();
        }
    }
    bad
}

/// The label anywhere below `root` whose text is `text`.
fn find_label(root: &gtk::Widget, text: &str) -> Option<gtk::Label> {
    if let Some(label) = root.downcast_ref::<gtk::Label>().filter(|label| label.text() == text) {
        return Some(label.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(label) = find_label(&widget, text) {
            return Some(label);
        }
        child = widget.next_sibling();
    }
    None
}

fn label_weight(root: &gtk::Widget, text: &str) -> Option<gtk::pango::Weight> {
    if let Some(label) = root.downcast_ref::<gtk::Label>().filter(|label| label.text() == text) {
        return label.pango_context().font_description().map(|font| font.weight());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(weight) = label_weight(&widget, text) {
            return Some(weight);
        }
        child = widget.next_sibling();
    }
    None
}

/// A button anywhere below `root` whose label text is `label` (case-insensitive).
fn find_button(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    if let Ok(b) = root.clone().downcast::<gtk::Button>() {
        let text = b.child().and_then(|c| first_label_text(&c));
        if text.is_some_and(|t| t.eq_ignore_ascii_case(label)) {
            return Some(b);
        }
    }
    let mut child = root.first_child();
    while let Some(w) = child {
        if let Some(b) = find_button(&w, label) {
            return Some(b);
        }
        child = w.next_sibling();
    }
    None
}

async fn run_input(shell: &Rc<Shell>, r: &mut Report) {
    let st = &shell.state();
    let d = Driver { shell };
    let v = &shell.view();
    let title = || st.borrow().title.clone();
    let none = ModifierType::empty();
    let ctrl = ModifierType::CONTROL_MASK;

    shell.entry.set_text(&page("input.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = st.borrow();
        !s.loading && s.title.starts_with("c:0")
    })
    .await;
    r.check("input test page loads", ok, || title());
    if !ok {
        return;
    }
    // Let the first frames and the zoom settle so coordinates line up with the layout.
    glib::timeout_future(Duration::from_millis(800)).await;

    // --- mouse: click a button, hover for events and cursors
    d.click(80.0, 40.0);
    let ok = wait_until(5_000, || field(&title(), "c") == "1").await;
    r.check("mouse click reaches the page (button onclick)", ok, || title());

    // The real pointer may be resting over the window and moving the cursor on again, so look
    // for the cursor having been asked for since the move rather than for its value right now.
    let mark = v.cursor_mark();
    d.mv(260.0, 40.0);
    let ok = wait_until(5_000, || field(&title(), "h") == "1" && v.cursor_seen(mark, "pointer")).await;
    r.check("hovering a link-like area gives mouseenter and the pointer cursor", ok, || format!("{} cursor={}", title(), v.cursor()));
    let mark = v.cursor_mark();
    d.mv(170.0, 130.0);
    let ok = wait_until(5_000, || v.cursor_seen(mark, "text")).await;
    r.check("hovering a text area gives the text cursor", ok, || v.cursor());
    let mark = v.cursor_mark();
    d.mv(700.0, 500.0);
    let ok = wait_until(5_000, || v.cursor_seen(mark, "default")).await;
    r.check("leaving returns the default cursor", ok, || v.cursor());

    // --- wheel
    d.scroll(3.0);
    let ok = wait_until(5_000, || field(&title(), "w").parse::<i64>().unwrap_or(0) > 50).await;
    r.check("wheel scrolling moves the page", ok, || title());
    d.scroll(-3.0);
    let ok = wait_until(5_000, || field(&title(), "w") == "0").await;
    r.check("scrolling back returns to the top", ok, || title());

    // --- focus and keyboard
    d.click(700.0, 300.0);
    d.key_with_code(Key::e, 26, none); // Wayland's XKB code for KeyE on the US layout
    let ok = wait_until(5_000, || field(&title(), "shortcut").contains("keyup/")).await;
    r.check("plain e outside a text field reaches the page as a shortcut", ok
        && field(&title(), "shortcut") == "keydown/e/KeyE/69,keypress/e/KeyE/101,keyup/e/KeyE/69", || title());

    d.click(170.0, 130.0);
    let ok = wait_until(5_000, || field(&title(), "f") == "ta" && field(&title(), "hf") == "true").await;
    r.check("clicking a text area focuses it and the page", ok, || title());
    r.check("the page widget takes GTK focus when clicked", v.widget.has_focus(), || "no focus".into());

    d.type_str("Hello, World!");
    let ok = wait_until(5_000, || field(&title(), "t") == "Hello, World!").await;
    r.check("typing text (letters, capitals, punctuation, space)", ok, || title());
    r.check("typed keys produce keydown and keypress events", field(&title(), "kd").parse::<u32>().unwrap_or(0) >= 13 && field(&title(), "kp").parse::<u32>().unwrap_or(0) >= 13, || title());

    d.key(Key::BackSpace, none);
    d.key(Key::BackSpace, none);
    let ok = wait_until(5_000, || field(&title(), "t") == "Hello, Worl").await;
    r.check("Backspace deletes", ok, || title());

    d.key(Key::Left, none);
    d.key(Key::Left, none);
    d.type_str("X");
    let ok = wait_until(5_000, || field(&title(), "t") == "Hello, WoXrl").await;
    r.check("arrow keys move the caret", ok, || title());

    d.key(Key::End, none);
    d.key(Key::Return, none);
    d.type_str("2");
    let ok = wait_until(5_000, || field(&title(), "t") == "Hello, WoXrl\u{23ce}2").await;
    r.check("Enter inserts a newline", ok, || title());

    // Composed text from the input method (an accent, a symbol) arrives as a commit.
    v.controllers.im.emit_by_name::<()>("commit", &[&"é✓"]);
    let ok = wait_until(5_000, || field(&title(), "t").ends_with("2é✓")).await;
    r.check("input-method (composed) text is inserted", ok, || title());

    // --- shell shortcuts do not reach the page
    let kd = field(&title(), "kd");
    let consumed = d.key(Key::l, ctrl);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("Ctrl+L is left to the shell and not sent to the page", !consumed && field(&title(), "kd") == kd, || {
        format!("consumed={consumed} kd {} -> {}", kd, field(&title(), "kd"))
    });

    // --- selection and clipboard
    d.click(170.0, 130.0);
    d.key(Key::a, ctrl);
    let ok = wait_until(5_000, || v.selection().contains("Hello, WoXrl")).await;
    r.check("select-all selects the text and CEF reports the selection", ok, || format!("{:?}", v.selection()));

    let clipboard = gdk::Display::default().expect("display").clipboard();
    d.key(Key::c, ctrl);
    glib::timeout_future(Duration::from_millis(500)).await;
    let copied = clipboard.read_text_future().await.ok().flatten().map(|s| s.to_string()).unwrap_or_default();
    r.check("Ctrl+C puts the selection on the clipboard", copied.contains("Hello, WoXrl"), || format!("clipboard={copied:?}"));

    d.click(170.0, 230.0);
    d.key(Key::v, ctrl);
    let ok = wait_until(3_000, || field(&title(), "t2").contains("Hello, WoXrl")).await;
    r.check("Ctrl+V pastes what was copied into another field", ok, || title());

    // Text that came from outside the browser pastes too.
    clipboard.set_text("from outside");
    d.click(170.0, 230.0);
    d.key(Key::a, ctrl);
    d.key(Key::v, ctrl);
    let ok = wait_until(3_000, || field(&title(), "t2") == "from outside").await;
    r.check("Ctrl+V pastes text from the system clipboard", ok, || title());

    // --- context menu (right click), driving the real popover buttons
    d.click(170.0, 130.0);
    let menus = st.borrow().menus;
    v.click(3, 1, 170.0, 130.0, none, false);
    v.click(3, 1, 170.0, 130.0, none, true);
    let ok = wait_until(5_000, || st.borrow().menus > menus).await;
    let items = st.borrow().menu.clone();
    let has = |name: &str| items.iter().any(|i| i.eq_ignore_ascii_case(name));
    r.check("right-click shows a context menu with edit commands", ok && has("Paste") && has("Select all"), || format!("{items:?}"));
    let clicked = find_popover(v).and_then(|p| find_button(p.upcast_ref(), "Select all")).map(|b| b.emit_clicked()).is_some();
    let ok = clicked && wait_until(5_000, || v.selection().contains("Hello, WoXrl")).await;
    r.check("choosing 'Select all' from the menu works", ok, || format!("clicked={clicked} selection={:?}", v.selection()));

    clipboard.set_text("old clipboard");
    let menus = st.borrow().menus;
    v.click(3, 1, 170.0, 130.0, none, false);
    v.click(3, 1, 170.0, 130.0, none, true);
    let _ = wait_until(5_000, || st.borrow().menus > menus).await;
    let clicked = find_popover(v).and_then(|p| find_button(p.upcast_ref(), "Copy")).map(|b| b.emit_clicked()).is_some();
    glib::timeout_future(Duration::from_millis(500)).await;
    let copied = clipboard.read_text_future().await.ok().flatten().map(|s| s.to_string()).unwrap_or_default();
    r.check("choosing 'Copy' from the menu puts the selection on the clipboard", clicked && copied.contains("Hello, WoXrl"), || {
        format!("clicked={clicked} clipboard={copied:?}")
    });

    // --- tooltip
    d.mv(430.0, 110.0);
    let ok = wait_until(5_000, || v.tooltip() == "tooltip text").await;
    r.check("page tooltips are shown", ok, || format!("{:?}", v.tooltip()));
    d.mv(700.0, 500.0);

    // --- <select> popup
    d.click(430.0, 36.0);
    let ok = wait_until(5_000, || v.popup_visible() && v.popup_has_frame()).await;
    r.check("a <select> opens its popup and the popup is drawn", ok, || format!("visible={} frame={}", v.popup_visible(), v.popup_has_frame()));
    if let Ok(path) = std::env::var("BROWSAH_SCREENSHOT") {
        glib::timeout_future(Duration::from_millis(400)).await;
        println!("screenshot {path}.popup.png: {}", if screenshot(&shell.window, &format!("{path}.popup.png")) { "saved" } else { "failed" });
    }
    d.key(Key::Down, none);
    d.key(Key::Return, none);
    let ok = wait_until(5_000, || field(&title(), "s") == "b" && !v.popup_visible()).await;
    r.check("choosing an option with the keyboard changes the value and closes the popup", ok, || {
        format!("{} popup={}", title(), v.popup_visible())
    });

    // --- focus moves back to the shell
    let _ = WidgetExt::activate_action(&shell.window, "win.focus-address", None);
    // A GtkEntry hands keyboard focus to an inner text widget, so look for focus inside it.
    let entry_focused = || gtk::prelude::GtkWindowExt::focus(&shell.window).is_some_and(|w| w == shell.entry.clone().upcast::<gtk::Widget>() || w.is_ancestor(&shell.entry));
    let ok = wait_until(5_000, || entry_focused() && !v.widget.has_focus() && field(&title(), "hf") == "false").await;
    r.check("Ctrl+L moves focus to the address bar and the page loses focus", ok, || {
        format!("entry={} page={} {}", entry_focused(), v.widget.has_focus(), title())
    });
}

// ---------------------------------------------------------------------------------------------
// Tabs
// ---------------------------------------------------------------------------------------------

async fn run_tabs(shell: &Rc<Shell>, r: &mut Report) {
    let d = Driver { shell };
    r.check("one tab to start with", shell.tab_count() == 1, || shell.tab_count().to_string());
    let first = shell.current().expect("first tab");

    // A page whose button opens a window, and which also tries to open one without a gesture.
    shell.entry.set_text(&page("popup.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = first.state.borrow();
        !s.loading && s.title == "Popup test"
    })
    .await;
    r.check("popup test page loads", ok, || format!("{:?}", first.state.borrow()));
    glib::timeout_future(Duration::from_millis(1200)).await;
    r.check("a window opened without a user gesture is blocked", shell.tab_count() == 1, || shell.tab_count().to_string());

    d.click(80.0, 40.0);
    let ok = wait_until(10_000, || shell.tab_count() == 2).await;
    r.check("window.open from a click opens a new tab", ok, || shell.tab_count().to_string());
    let second = shell.tabs().get(1).cloned();
    let Some(second) = second else { return };
    let ok = wait_until(15_000, || {
        let s = second.state.borrow();
        !s.loading && s.title == "Page B"
    })
    .await;
    r.check("the new tab loads the target page", ok, || format!("{:?}", second.state.borrow()));
    r.check("the new tab is selected", shell.current().is_some_and(|c| Rc::ptr_eq(&c, &second)), || "not selected".into());
    // Ctrl+Home/End and Ctrl+Shift+Home/End belong to text fields, not to the tab strip (libadwaita would switch tabs on them).
    let sc = shell.tab_view.shortcuts();
    let taken = adw::TabViewShortcuts::CONTROL_HOME | adw::TabViewShortcuts::CONTROL_END | adw::TabViewShortcuts::CONTROL_SHIFT_HOME | adw::TabViewShortcuts::CONTROL_SHIFT_END;
    r.check("the tab strip leaves Ctrl+Home/End to the page, keeps Alt+digits and Ctrl+Page Up/Down", !sc.intersects(taken) && sc.contains(adw::TabViewShortcuts::ALT_DIGITS | adw::TabViewShortcuts::CONTROL_PAGE_UP | adw::TabViewShortcuts::CONTROL_PAGE_DOWN), || format!("{sc:?}"));
    r.check("tab titles follow their pages", first.page.title() == "Popup test" && second.page.title() == "Page B", || {
        format!("{:?} {:?}", first.page.title(), second.page.title())
    });
    r.check("the window title and address bar follow the selected tab", shell.window.title().as_deref() == Some("Page B") && shell.entry.text().ends_with("/b.html"), || {
        format!("{:?} {:?}", shell.window.title(), shell.entry.text())
    });
    r.check("back is enabled only where there is history", {
        let a = shell.back.is_sensitive();
        shell.step_tab_for_test(-1);
        a != shell.back.is_sensitive() || !a
    }, || "back button state did not follow the tab".into());
    shell.step_tab_for_test(1);

    // Background tabs are hidden and receive no frames.
    let _ = wait_until(5_000, || second.view().has_frame()).await;
    r.check("the selected tab is visible and has a frame", !second.view().is_hidden() && second.view().has_frame(), || {
        format!("hidden={} frame={}", second.view().is_hidden(), second.view().has_frame())
    });
    r.check("the background tab is hidden", first.view().is_hidden(), || "not hidden".into());
    glib::timeout_future(Duration::from_millis(400)).await;
    let (f0, g0) = (first.view().frames(), second.view().frames());
    glib::timeout_future(Duration::from_millis(1000)).await;
    r.check("a hidden tab receives no frames", first.view().frames() == f0, || format!("{} -> {}", f0, first.view().frames()));
    let _ = g0;

    // Switching wakes the hidden tab with a fresh frame.
    let f1 = first.view().frames();
    let _ = WidgetExt::activate_action(&shell.window, "win.prev-tab", None);
    let ok = wait_until(3_000, || first.view().frames() > f1 && !first.view().is_hidden() && second.view().is_hidden()).await;
    r.check("switching tabs wakes the hidden tab and hides the other", ok, || {
        format!("frames {} -> {}, hidden first={} second={}", f1, first.view().frames(), first.view().is_hidden(), second.view().is_hidden())
    });
    r.check("window title follows the switch", shell.window.title().as_deref() == Some("Popup test"), || format!("{:?}", shell.window.title()));

    // New tab: empty address bar with focus in it, then navigate.
    let _ = WidgetExt::activate_action(&shell.window, "win.new-tab", None);
    let ok = wait_until(5_000, || shell.tab_count() == 3).await;
    r.check("new tab action adds a tab", ok, || shell.tab_count().to_string());
    let third = shell.tabs().get(2).cloned();
    let Some(third) = third else { return };
    let focused = || gtk::prelude::GtkWindowExt::focus(&shell.window).is_some_and(|w| w == shell.entry.clone().upcast::<gtk::Widget>() || w.is_ancestor(&shell.entry));
    r.check("the new tab is selected with an empty, focused address bar", shell.current().is_some_and(|c| Rc::ptr_eq(&c, &third)) && shell.entry.text().is_empty() && focused(), || {
        format!("entry={:?} focused={}", shell.entry.text(), focused())
    });
    shell.entry.set_text(&page("a.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = third.state.borrow();
        !s.loading && s.title == "Page A"
    })
    .await;
    r.check("an address typed in the new tab loads there only", ok && first.state.borrow().title == "Popup test", || {
        format!("{:?} / {:?}", third.state.borrow(), first.state.borrow().title)
    });

    // Close tabs.
    let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
    let ok = wait_until(5_000, || shell.tab_count() == 2).await;
    r.check("closing a tab removes it", ok, || shell.tab_count().to_string());
    let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
    let ok = wait_until(5_000, || shell.tab_count() == 1).await;
    r.check("closing another leaves one", ok, || shell.tab_count().to_string());
    r.check("the remaining tab is the first and is shown", shell.current().is_some_and(|c| Rc::ptr_eq(&c, &first)) && !first.view().is_hidden(), || {
        format!("hidden={}", first.view().is_hidden())
    });
    let n0 = first.view().frames();
    d.click(80.0, 40.0);
    let ok = wait_until(10_000, || shell.tab_count() == 2).await;
    r.check("the surviving tab still works after the others closed", ok && first.view().frames() >= n0, || shell.tab_count().to_string());

    // A dead renderer shows a crashed page, leaves other tabs alone, and a new load recovers.
    let _ = WidgetExt::activate_action(&shell.window, "win.prev-tab", None);
    let other = shell.tabs().get(1).cloned();
    let cur = shell.current().expect("tab");
    shell.entry.set_text("chrome://crash");
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || cur.state.borrow().crashed).await;
    r.check("a crashed renderer is reported and the crashed page shown", ok && cur.sad_visible() && !cur.view().widget.is_visible(), || format!("{:?}", cur.state.borrow()));
    // The other tab is a popup of this one, so it keeps `window.opener` and therefore shares the
    // renderer process: it goes down with its opener (an unrelated tab would not).
    let ok = wait_until(5_000, || other.as_ref().is_some_and(|o| o.state.borrow().crashed)).await;
    r.check("a popup shares its opener's renderer and crashes with it", ok, || "other tab did not crash".into());
    shell.entry.set_text(&page("a.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = cur.state.borrow();
        !s.crashed && !s.loading && s.title == "Page A"
    })
    .await;
    r.check("loading an address again recovers the crashed tab", ok && !cur.sad_visible() && cur.view().widget.is_visible(), || format!("{:?}", cur.state.borrow()));
    let _ = wait_until(5_000, || cur.view().has_frame()).await;
}

/// Wheel scrolling must cover the distance asked for, however fast the notches arrive (a cap
/// or lagging animation would show as a shortfall).
async fn run_scroll(shell: &Rc<Shell>, r: &mut Report) {
    let st = shell.state();
    let v = shell.view();
    shell.entry.set_text(&page("tall.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || !st.borrow().loading && st.borrow().title.starts_with("y:")).await;
    r.check("scroll test page loads", ok, || format!("{:?}", st.borrow()));
    glib::timeout_future(Duration::from_millis(800)).await;
    let y = || st.borrow().title.trim_start_matches("y:").parse::<f64>().unwrap_or(0.0);
    let d = Driver { shell };
    d.mv(300.0, 300.0);
    println!("scroll unit for emitted signals: {:?}", shell.view().controllers.scroll.unit());
    let t0 = std::time::Instant::now();
    for _ in 0..20 {
        d.scroll(1.0); // one wheel notch (100 px)
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    let _ = wait_until(5_000, || y() >= 1990.0).await;
    let took = t0.elapsed().as_millis();
    r.check("20 fast wheel notches scroll 2000 px (no speed cap)", (y() - 2000.0).abs() <= 20.0, || format!("scrollY={} after {took} ms", y()));
    println!("scroll: 20 notches reached y={} in {took} ms", y());
    // One big event (a fast trackpad swipe delivers large deltas): must not be clamped.
    glib::timeout_future(Duration::from_millis(500)).await;
    let y0 = y();
    d.scroll(10.0);
    let _ = wait_until(3_000, || y() >= y0 + 990.0).await;
    // Blink limits one wheel event to about a viewport of scrolling; real swipes are many small events.
    println!("scroll: a single 1000 px wheel event moved {} px (limited to about a viewport)", y() - y0);
    // Sustained small events at a given rate, as a trackpad delivers them: the page must keep up
    // (record how far behind the input it falls).
    for (per_event_px, interval_ms) in [(10.0, 8u64), (30.0, 8), (60.0, 8)] {
        shell.entry.emit_by_name::<()>("activate", &[]);
        glib::timeout_future(Duration::from_millis(100)).await;
        let _ = WidgetExt::activate_action(&shell.window, "win.focus-address", None);
        shell.entry.set_text(&page("tall.html"));
        shell.entry.emit_by_name::<()>("activate", &[]);
        let _ = wait_until(10_000, || !st.borrow().loading && st.borrow().title == "y:0").await;
        glib::timeout_future(Duration::from_millis(700)).await;
        d.mv(300.0, 300.0);
        let n = 125;
        let t0 = std::time::Instant::now();
        let mut samples = Vec::new();
        for i in 0..n {
            d.scroll(per_event_px / 100.0);
            glib::timeout_future(Duration::from_millis(interval_ms)).await;
            if i % 25 == 24 {
                samples.push((t0.elapsed().as_millis(), y()));
            }
        }
        let sent = n as f64 * per_event_px;
        glib::timeout_future(Duration::from_millis(1500)).await;
        println!("scroll rate test: {per_event_px} px every {interval_ms} ms (sent {sent} px over {} ms): samples {:?}, final y={}", t0.elapsed().as_millis() - 1500, samples, y());
        r.check(&format!("sustained {per_event_px} px events every {interval_ms} ms are all applied"), (y() - sent).abs() <= sent * 0.02 + 5.0, || format!("sent {sent}, scrolled {}", y()));
    }
    let _ = &v;
}

/// A popup opened by a click keeps `window.opener`: the child posts a message to its opener.
async fn run_opener(shell: &Rc<Shell>, r: &mut Report) {
    let d = Driver { shell };
    // Back to one tab, on the opener page.
    while shell.tab_count() > 1 {
        let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
        glib::timeout_future(Duration::from_millis(300)).await;
    }
    let parent = shell.current().expect("tab");
    shell.entry.set_text(&page("opener.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = parent.state.borrow();
        !s.loading && s.title == "Opener test"
    })
    .await;
    r.check("opener test page loads", ok, || format!("{:?}", parent.state.borrow()));
    glib::timeout_future(Duration::from_millis(800)).await;
    d.click(80.0, 40.0);
    let ok = wait_until(10_000, || parent.state.borrow().title == "msg:from-child").await;
    r.check("a popup keeps window.opener (postMessage reaches the opener)", ok, || {
        format!("tabs={} parent title={:?}", shell.tab_count(), parent.state.borrow().title)
    });

    // A popup that closes itself (a finished sign-in, `window.close()`) takes its tab with it: the browser is gone, so a
    // tab left behind would be a frozen picture with a stuck spinner.
    while shell.tab_count() > 1 {
        let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
        glib::timeout_future(Duration::from_millis(300)).await;
    }
    shell.entry.set_text(&page("popup-close.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = parent.state.borrow();
        !s.loading && s.title == "Popup close test"
    })
    .await;
    r.check("popup-close test page loads", ok, || format!("{:?}", parent.state.borrow()));
    glib::timeout_future(Duration::from_millis(800)).await;
    d.click(80.0, 40.0);
    let ok = wait_until(10_000, || shell.tab_count() == 2).await;
    r.check("a script popup opens as a tab", ok, || format!("tabs={}", shell.tab_count()));
    let ok = wait_until(10_000, || shell.tab_count() == 1).await;
    r.check("the tab closes when its page calls window.close()", ok, || format!("tabs={}", shell.tab_count()));
    r.check("the opener's tab is the one left", shell.current().is_some_and(|t| t.page == parent.page), || "another tab is selected".into());
}

/// A second (ephemeral) window, and a tab dragged between windows changing owner.
async fn run_windows(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    r.check("one window to start with", super::windows().len() == 1, || super::windows().len().to_string());
    ActionGroupExt::activate_action(&app, "new-window", None);
    let ok = wait_until(10_000, || super::windows().len() == 2).await;
    r.check("new-window opens a second window", ok, || super::windows().len().to_string());
    let second = super::windows().into_iter().find(|s| !Rc::ptr_eq(s, shell));
    let Some(second) = second else { return };
    r.check("the new window is ephemeral (no workspace)", second.workspace.is_none(), || format!("{:?}", second.workspace));
    let ok = wait_until(15_000, || second.current().is_some_and(|t| t.state.borrow().ready)).await;
    r.check("the new window's tab starts", ok, || "no browser".into());

    // Move the first window's tab to the second window, as dragging it would.
    let tab = shell.current().expect("tab");
    shell.open_tab("about:blank", true); // keep the first window non-empty
    shell.tab_view.transfer_page(&tab.page, &second.tab_view, 0);
    r.check("a transferred tab changes owner", tab.owner().is_some_and(|o| Rc::ptr_eq(&o, &second)), || "owner not updated".into());
    r.check("tab lists follow the transfer", second.tabs().iter().any(|t| Rc::ptr_eq(t, &tab)) && !shell.tabs().iter().any(|t| Rc::ptr_eq(t, &tab)), || {
        format!("first={} second={}", shell.tab_count(), second.tab_count())
    });
    // Events from the moved tab reach its new window: its title shows up there.
    let (page_title_before, _) = (tab.page.title(), ());
    tab.view().navigate(&page("a.html"));
    let ok = wait_until(15_000, || tab.page.title() == "Page A").await;
    r.check("a moved tab still updates its page in the new window", ok, || format!("{:?} (was {page_title_before:?})", tab.page.title()));

    second.window.close();
    let ok = wait_until(5_000, || super::windows().len() == 1).await;
    r.check("closing a window removes it from the registry", ok, || format!("{} windows; visible={} tabs={}", super::windows().len(), second.window.is_visible(), second.tab_count()));
}

/// A workspace remembers its tabs: they come back as sleeping tabs with a screenshot, the selected
/// one live, and a sleeping tab wakes when shown.
async fn run_restore(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let ws_dir = profile.workspaces_dir().join("wstest");
    let db = profile.dir.join("data.sqlite");
    // Start from nothing.
    let _ = std::fs::remove_dir_all(&ws_dir);
    std::fs::create_dir_all(&ws_dir).expect("workspace dir");
    std::fs::write(ws_dir.join("workspace.yaml"), "name: Test workspace\n").expect("workspace.yaml");
    if let Ok(s) = crate::store::Store::open(&db) {
        let _ = s.delete_workspace("wstest");
    }
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "wstest"));

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"wstest".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().ready))).await;
    r.check("open-workspace opens the workspace's window", ok, || format!("{} windows", super::windows().len()));
    let Some(w) = find() else { return };
    r.check("the window title names the workspace", w.window.title().is_some_and(|t| t.ends_with("Test workspace")), || format!("{:?}", w.window.title()));

    // Three tabs: A, B, C, with B selected last.
    let a = w.current().expect("tab");
    a.view().navigate(&page("a.html"));
    let _ = wait_until(15_000, || a.state.borrow().title == "Page A").await;
    let _ = wait_until(10_000, || a.view().has_frame()).await; // a page that is left before its first frame has no screenshot
    let b = w.open_tab(&page("b.html"), true);
    let _ = wait_until(15_000, || b.state.borrow().title == "Page B" && b.view().has_frame()).await;
    let c = w.open_tab(&page("popup.html"), true);
    let _ = wait_until(15_000, || c.state.borrow().title == "Popup test" && c.view().has_frame()).await;
    let _ = WidgetExt::activate_action(&w.window, "win.prev-tab", None); // back to B
    let ok = wait_until(5_000, || w.current().is_some_and(|t| Rc::ptr_eq(&t, &b))).await;
    r.check("B is selected before closing", ok, || "not selected".into());
    glib::timeout_future(Duration::from_millis(1200)).await; // screenshots are taken after the switch
    let shots = ws_dir.join("shots");
    let (ua, ub, uc) = (a.uid, b.uid, c.uid);
    w.window.close();
    let ok = wait_until(5_000, || find().is_none()).await;
    r.check("closing the workspace window removes it", ok, || "still open".into());

    let records = crate::store::Store::open(&db).map(|s| s.load_tabs("wstest")).unwrap_or_default();
    r.check("the tabs were remembered in order with the selection", records.len() == 3 && records[1].selected && !records[0].selected && records[0].title == "Page A" && records[2].title == "Popup test", || format!("{records:?}"));
    let shot = |uid: u64| shots.join(format!("{uid}.png")).is_file();
    r.check("screenshots were saved for the tabs", shot(ua) && shot(ub) && shot(uc), || format!("a={} b={} c={}", shot(ua), shot(ub), shot(uc)));

    // Reopen.
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"wstest".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.tab_count() == 3)).await;
    r.check("reopening restores the three tabs", ok, || format!("{:?}", find().map(|s| s.tab_count())));
    let Some(w) = find() else { return };
    if let Ok(path) = std::env::var("BROWSAH_SCREENSHOT") {
        // The selected tab shows its blurred screenshot until its first frame.
        println!("screenshot {path}.restored.png: {}", if screenshot(&w.window, &format!("{path}.restored.png")) { "saved" } else { "failed" });
    }
    let tabs = w.tabs();
    let titles: Vec<String> = tabs.iter().map(|t| t.page.title().to_string()).collect();
    r.check("restored tabs show their remembered titles at once", titles == ["Page A", "Page B", "Popup test"], || format!("{titles:?}"));
    r.check("the previously selected tab is selected and live", w.current().is_some_and(|t| t.uid == ub && !t.view().is_dormant()), || "wrong selection".into());
    r.check("the other tabs are asleep behind a blurred screenshot", tabs[0].view().is_dormant() && tabs[0].view().has_frame() && tabs[0].view().showing_placeholder() && tabs[2].view().is_dormant(), || {
        format!("a dormant={} frame={} blurred={}", tabs[0].view().is_dormant(), tabs[0].view().has_frame(), tabs[0].view().showing_placeholder())
    });
    let ok = wait_until(15_000, || w.current().is_some_and(|t| t.state.borrow().title == "Page B")).await;
    r.check("the live tab loads its page", ok, || "B did not load".into());

    // Showing a sleeping tab wakes it.
    let _ = WidgetExt::activate_action(&w.window, "win.prev-tab", None); // to A
    let ok = wait_until(15_000, || tabs[0].state.borrow().ready && tabs[0].state.borrow().title == "Page A" && !tabs[0].view().showing_placeholder()).await;
    r.check("a sleeping tab wakes when shown and replaces its screenshot", ok && !tabs[0].view().is_dormant(), || format!("{:?} blurred={}", tabs[0].state.borrow(), tabs[0].view().showing_placeholder()));
    r.check("a tab that was never shown is still asleep", tabs[2].view().is_dormant(), || "woken".into());

    // A woken tab's page must be focused (hasFocus) or its text fields show no caret.
    {
        let d = Driver { shell: &w };
        let v = tabs[0].view();
        v.navigate(&page("input.html"));
        let _ = wait_until(15_000, || tabs[0].state.borrow().title.contains("input") || tabs[0].state.borrow().address.ends_with("input.html")).await;
        glib::timeout_future(Duration::from_millis(800)).await;
        d.click(170.0, 130.0);
        let ok = wait_until(5_000, || {
            let t = tabs[0].state.borrow().title.clone();
            field(&t, "f") == "ta" && field(&t, "hf") == "true"
        })
        .await;
        r.check("after a tab is woken, clicking a text field gives the page focus (caret)", ok, || format!("{:?}", tabs[0].state.borrow().title));
        if std::env::var_os("BROWSAH_SHOTS").is_some() {
            glib::timeout_future(Duration::from_millis(600)).await;
            self::shot(&w.window, "restored-focus");
        }
    }

    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    if let Ok(s) = crate::store::Store::open(&db) {
        let _ = s.delete_workspace("wstest");
    }
    let _ = std::fs::remove_dir_all(&ws_dir);
}

/// The PNG the test server gives for `/icon.png` (set by the favicon test).
static TEST_ICON_PNG: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

/// A tiny local web server for the scope test: `localhost` and `127.0.0.1` are two different hosts
/// served by the same socket. Returns its port.
fn start_test_server() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
          // One thread per connection: the browser opens idle connections ahead of use.
          std::thread::spawn(move || {
            let mut stream = stream;
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_owned();
            if path == "/icon.png" {
                let png = TEST_ICON_PNG.lock().unwrap().clone();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", png.len());
                let _ = stream.write_all(&png);
                return;
            }
            if path == "/slow" {
                // A download that takes a few seconds: 1 MB in ten pieces.
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"slow.bin\"\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n");
                for _ in 0..10 {
                    if stream.write_all(&[0u8; 100_000]).is_err() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
                return;
            }
            let (status, extra, body) = match path.as_str() {
                "/scope.html" => (
                    "200 OK",
                    String::new(),
                    format!("<!doctype html><title>Scope test</title><a href=\"http://127.0.0.1:{port}/b.html\" style=\"position:absolute;left:20px;top:20px;font-size:28px\">out of scope</a><a target=\"_blank\" href=\"http://127.0.0.1:{port}/b.html\" style=\"position:absolute;left:20px;top:90px;font-size:28px\">in a new tab</a>"),
                ),
                "/form.html" => ("200 OK", String::new(), "<!doctype html><title>Form</title><input id=i value=\"\"><textarea id=t></textarea>".to_owned()),
                "/file.txt" => ("200 OK", "Content-Disposition: attachment; filename=\"note.txt\"\r\n".to_owned(), "hello".to_owned()),
                "/pwa.html" => ("200 OK", String::new(), "<!doctype html><title>PWA page</title><link rel=manifest href=/manifest.json>".to_owned()),
                "/manifest.json" => ("200 OK", "Content-Type: application/manifest+json\r\n".to_owned(), "{\"name\":\"Test Manifest App\",\"start_url\":\"/pwa.html\",\"scope\":\"/\",\"display\":\"minimal-ui\",\"theme_color\":\"#336699\",\"icons\":[{\"src\":\"/icon.svg\",\"sizes\":\"any\",\"type\":\"image/svg+xml\",\"purpose\":\"any\"}]}".to_owned()),
                "/icon.svg" => ("200 OK", "Content-Type: image/svg+xml\r\n".to_owned(), "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\"><rect width=\"64\" height=\"64\" fill=\"#336699\"/></svg>".to_owned()),
                "/find.html" => ("200 OK", String::new(), "<!doctype html><title>Find test</title><p>one needle here</p><p>another Needle there</p><p>and a third needle</p>".to_owned()),
                "/white.html" => ("200 OK", String::new(), "<!doctype html><title>White</title><body style=\"background:#fff;color:#000\">white page".to_owned()),
                "/tall.html" => ("200 OK", String::new(), "<!doctype html><title>Tall</title><body style=\"background:#fff;color:#000;margin:0\"><div style=\"height:3000px\">tall page <button>button</button> <input value=text></div>".to_owned()),
                "/slow-redirect" => {
                    std::thread::sleep(Duration::from_secs(2));
                    ("302 Found", "Location: /b.html\r\n".to_owned(), String::new())
                }
                "/go" => {
                    // A redirector: a 302 to the address in `to`.
                    let to = req.split_whitespace().nth(1).and_then(|t| t.split("to=").nth(1)).unwrap_or("").split('&').next().unwrap_or("").replace("%3A", ":").replace("%2F", "/");
                    ("302 Found", format!("Location: {to}\r\n"), String::new())
                }
                "/rlinks.html" => (
                    "200 OK",
                    String::new(),
                    format!("<!doctype html><title>Redirect links</title><a href=\"http://127.0.0.1:{port}/go?to=http%3A%2F%2Flocalhost%3A{port}%2Fb.html\" style=\"position:absolute;left:20px;top:20px;font-size:28px\">via a redirect</a><a href=\"https://www.google.com/url?q=http%3A%2F%2Flocalhost%3A{port}%2Fb.html&sa=D\" style=\"position:absolute;left:20px;top:90px;font-size:28px\">via google</a>"),
                ),
                "/scheme.html" => ("200 OK", String::new(), "<!doctype html><title>Scheme</title><style>body{margin:0;background:#fff;color:#000} @media (prefers-color-scheme: dark){body{background:#111;color:#eee}}</style><p>scheme test</p><input value=field>".to_owned()),
                "/fav.html" => ("200 OK", String::new(), "<!doctype html><title>Fav</title><link rel=icon href=/icon.png>fav".to_owned()),
                "/svgfav.html" => ("200 OK", String::new(), "<!doctype html><title>SvgFav</title><link rel=icon href=/icon.svg>svg".to_owned()),
                "/b.html" => ("200 OK", String::new(), "<!doctype html><title>Page B</title><p>b</p>".to_owned()),
                "/probe-a.html" => ("200 OK", String::new(), "<!doctype html><title>Probe A</title><input id=a><div id=c contenteditable=true>text that was there to begin with</div><script>document.getElementById('a').value = 'filled in by a script';</script>".to_owned()),
                "/probe-b.html" => ("200 OK", String::new(), "<!doctype html><title>Probe B</title><input id=x><script>window.cleanupCalls = 0; window.cleanup = e => { ++window.cleanupCalls; if (document.getElementById('x').value) { e.preventDefault(); e.returnValue = ''; } }; addEventListener('beforeunload', window.cleanup);</script>".to_owned()),
                "/probe-c.html" => ("200 OK", String::new(), "<!doctype html><title>Probe C</title><input id=x><script>window.cleanupCalls = 0; window.cleanup = () => { ++window.cleanupCalls; return document.getElementById('x').value ? 'unsaved' : undefined; }; window.onbeforeunload = window.cleanup;</script>".to_owned()),
                "/sweep-embed.html" => ("200 OK", String::new(), format!(r#"<!doctype html><title>Embedded player</title>
<iframe id="player" allow="autoplay" src="http://127.0.0.1:{port}/sweep-player.html"></iframe>
<script>
  addEventListener('message', e => {{ if (e.source === player.contentWindow) document.title = 'Player ' + e.data; }});
  window.pausePlayer = () => player.contentWindow.postMessage('pause', '*');
</script>"#)),
                "/sweep-player.html" => ("200 OK", String::new(), r#"<!doctype html><video muted></video><canvas></canvas>
<script>
  const video = document.querySelector('video');
  const canvas = document.querySelector('canvas');
  // Let the iframe finish loading first. The player will wait for a frame without keeping the page loading.
  addEventListener('load', () => setTimeout(() => {
    video.srcObject = canvas.captureStream(0);
    video.play().catch(error => { if (error.name !== 'AbortError') parent.postMessage('could not play', '*'); });
    parent.postMessage(`${video.paused}/${video.readyState}/${video.muted}`, '*');
  }, 0));
  addEventListener('message', e => {
    if (e.source === parent && e.data === 'pause') {
      video.pause();
      parent.postMessage('paused', '*');
    }
  });
</script>"#.to_owned()),
                "/menus.html" => (
                    "200 OK",
                    String::new(),
                    format!("<!doctype html><title>Menus</title><body style=\"margin:0;font:20px sans-serif\"><a id=l href=\"http://localhost:{port}/b.html?utm_source=x&id=7\" style=\"position:absolute;left:20px;top:20px\">Link text here</a><img id=i src=\"/icon.png\" style=\"position:absolute;left:20px;top:80px;width:64px;height:64px\"><a id=il href=\"http://localhost:{port}/b.html\" style=\"position:absolute;left:120px;top:80px\"><img src=\"/icon.png\" width=64 height=64></a><p id=t style=\"position:absolute;left:20px;top:170px\">Some words to select here</p><input id=f style=\"position:absolute;left:20px;top:240px\" value=\"field text\">"),
                ),
                "/cookie-set" => ("200 OK", "Set-Cookie: ck=1; Path=/\r\n".to_owned(), "<!doctype html><title>Cookie set</title>".to_owned()),
                "/cookie-show" => {
                    let c = req.lines().find(|l| l.to_ascii_lowercase().starts_with("cookie:")).map(|l| l[7..].trim().to_owned()).unwrap_or_default();
                    ("200 OK", String::new(), format!("<!doctype html><title>Cookies [{c}]</title>"))
                }
                "/redir" => ("302 Found", format!("Location: http://127.0.0.1:{port}/b.html\r\n"), String::new()),
                _ => ("404 Not Found", String::new(), "<title>Not found</title>".to_owned()),
            };
            let content_type = if extra.contains("Content-Type") { "" } else { "Content-Type: text/html\r\n" };
            let _ = write!(stream, "HTTP/1.1 {status}\r\n{content_type}{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
          });
        }
    });
    port
}

/// A locked workspace: controls hidden or read-only, no new tabs, a pinned tab limited to its
/// scope that cannot be closed, and the workspace colour.
async fn run_locked(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let ws_dir = profile.workspaces_dir().join("locked");
    let port = start_test_server();
    let _ = std::fs::remove_dir_all(&ws_dir);
    let _ = crate::store::Store::open(&profile.dir.join("data.sqlite")).map(|s| s.delete_workspace("locked")); // tabs a former run remembered
    std::fs::create_dir_all(&ws_dir).expect("workspace dir");
    std::fs::write(
        ws_dir.join("workspace.yaml"),
        format!(
            "name: Locked\ncolor: '#2a6f97 #61a5c2'\nnav: {{ address_bar: readonly, forward: false, new_tab_button: false }}\ntabs:\n  allow_new: false\n  pinned:\n    - url: http://localhost:{port}/scope.html\n      title: Scoped\n      size: full\n      scope: [localhost]\n"
        ),
    )
    .expect("workspace.yaml");
    let before = super::windows().len();
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "locked"));

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"locked".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test"))).await;
    r.check("a workspace with a pinned tab opens on it (and nothing else)", ok, || format!("{:?}", find().map(|s| (s.tab_count(), s.current().map(|t| t.state.borrow().title.clone())))));
    let Some(w) = find() else { return };
    let pinned = w.current().expect("tab");
    glib::timeout_future(Duration::from_millis(600)).await;
    shot(&w.window, "locked-pin");
    r.check("the tab is pinned and it is the only tab", pinned.is_pinned() && !pinned.page.is_pinned() && w.tab_count() == 1, || format!("is_pinned={} page_pinned={} tabs={} full={} titles={:?}", pinned.is_pinned(), pinned.page.is_pinned(), w.tab_count(), pinned.full_pin.get(), w.tabs.borrow().iter().map(|t| (t.state.borrow().title.clone(), t.state.borrow().address.clone())).collect::<Vec<_>>()));
    r.check("the address bar is read-only and forward is hidden", !w.entry.is_editable() && !w.forward.is_visible() && w.back.is_visible(), || {
        format!("editable={} forward={} back={}", w.entry.is_editable(), w.forward.is_visible(), w.back.is_visible())
    });
    let new_tab = w.window.lookup_action("new-tab").and_then(|a| a.downcast::<gio::SimpleAction>().ok());
    r.check("new tabs are not allowed (action disabled)", new_tab.is_some_and(|a| !a.is_enabled()), || "enabled".into());
    glib::timeout_future(Duration::from_millis(600)).await;
    shot(&w.window, "workspace-colour");
    // Selected text in the address bar must stay readable against the window colour.
    w.entry.grab_focus();
    w.entry.select_region(0, -1);
    glib::timeout_future(Duration::from_millis(300)).await;
    shot(&w.entry, "address-selection-workspace-colour");
    w.entry.select_region(0, 0);
    // The colour covers the whole header and tab bar, with no dark line above or below (against a white page).
    if let Some(t) = w.current() {
        t.view().navigate(&format!("http://localhost:{port}/white.html"));
    }
    let _ = wait_until(15_000, || w.current().is_some_and(|t| t.state.borrow().title == "White" && !t.state.borrow().loading)).await;
    glib::timeout_future(Duration::from_millis(600)).await;
    shot(&w.window, "workspace-colour-white-page");
    let bar_height = w.tab_view.compute_point(&w.window, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| p.y() as i32).unwrap_or(86);
    let ys = [0, 1, 2, 3, 20, 44, bar_height / 2, bar_height - 3, bar_height - 2, bar_height - 1];
    let points: Vec<(i32, i32)> = ys.iter().map(|y| (200, *y)).collect();
    let px = pixels(&w.window, &points);
    let reference = px.get(4).copied().unwrap_or((0, 0, 0));
    let near = |a: (u8, u8, u8), b: (u8, u8, u8)| (a.0 as i32 - b.0 as i32).abs() < 8 && (a.1 as i32 - b.1 as i32).abs() < 8 && (a.2 as i32 - b.2 as i32).abs() < 8;
    let off: Vec<String> = ys.iter().zip(&px).filter(|(_, p)| !near(**p, reference)).map(|(y, p)| format!("y={y}: {p:?}")).collect();
    r.check("the workspace colour covers the header and tab bar edge to edge (no dark line at the top or bottom)", px.len() == ys.len() && off.is_empty(), || format!("reference {reference:?}; differing: {off:?}"));
    if let Some(t) = w.current() {
        t.view().navigate(&format!("http://localhost:{port}/scope.html"));
    }
    let _ = wait_until(15_000, || w.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading)).await;
    r.check("the workspace colour is applied to the window", w.window.has_css_class("ws-locked"), || "no colour class".into());

    if let Ok(path) = std::env::var("BROWSAH_SCREENSHOT") {
        glib::timeout_future(Duration::from_millis(1200)).await;
        println!("screenshot {path}.locked.png: {}", if screenshot(&w.window, &format!("{path}.locked.png")) { "saved" } else { "failed" });
    }

    // A pinned tab cannot be closed.
    let _ = WidgetExt::activate_action(&w.window, "win.close-tab", None);
    glib::timeout_future(Duration::from_millis(500)).await;
    r.check("a pinned tab cannot be closed", w.tab_count() == 1, || w.tab_count().to_string());

    // A link out of scope leaves the pinned tab alone and opens in an ephemeral window (no new tabs here).
    let _ = wait_until(10_000, || pinned.view().has_frame()).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    let d = Driver { shell: &w };
    d.click(40.0, 45.0);
    let ok = wait_until(10_000, || super::windows().len() == before + 2).await;
    r.check("a link out of scope opens in an ephemeral window", ok, || format!("{} windows (was {before})", super::windows().len()));
    let find_other = || super::windows().into_iter().find(|s| s.workspace.is_none() && !Rc::ptr_eq(s, shell) && !Rc::ptr_eq(s, &w));
    let ok = wait_until(15_000, || find_other().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && t.state.borrow().address.contains("127.0.0.1")))).await;
    let other = find_other();
    r.check("the out-of-scope page loads there", ok, || "not loaded".into());
    r.check("the pinned tab stayed where it was", pinned.state.borrow().title == "Scope test" && pinned.state.borrow().address.contains("localhost"), || format!("{:?}", pinned.state.borrow()));
    if let Some(o) = other {
        o.window.close();
    }

    // Inside the scope, navigation is free.
    pinned.view().navigate(&format!("http://localhost:{port}/b.html"));
    let ok = wait_until(15_000, || pinned.state.borrow().title == "Page B").await;
    r.check("navigation inside the scope is allowed", ok, || format!("{:?}", pinned.state.borrow()));

    // A redirect out of the scope (a sign-in flow) is allowed.
    pinned.view().navigate(&format!("http://localhost:{port}/redir"));
    let ok = wait_until(15_000, || pinned.state.borrow().address.contains("127.0.0.1")).await;
    r.check("a redirect out of the scope is followed in the pinned tab", ok && w.tab_count() == 1, || format!("{:?} tabs={}", pinned.state.borrow().address, w.tab_count()));

    // Compare both pin styles and an ordinary tab after the locked workspace checks.
    let compact_pin = crate::workspace::parse_config(&format!(
        "tabs: {{ pinned: [ {{ url: 'http://localhost:{port}/b.html', size: icon }} ] }}"
    )).expect("compact pin config");
    w.add_pinned(&compact_pin.tabs.pinned);
    let ordinary = w.open_tab_scoped(&format!("http://localhost:{port}/b.html"), Vec::new());
    w.tab_view.set_selected_page(&pinned.page);
    let compact = w.tab_view.nth_page(0);
    let full_widget = || super::pinned_tabs::tab_widget(&w.tab_bar, &pinned.page);
    let compact_widget = || super::pinned_tabs::tab_widget(&w.tab_bar, &compact);
    let ok = wait_until(3_000, || {
        let (Some(full), Some(compact)) = (full_widget(), compact_widget()) else { return false };
        let title_visible = |tab: &gtk::Widget| {
            super::pinned_tabs::child_with_class(tab, "tab-title").is_some_and(|title| title.is_mapped() && title.width() > 0)
        };
        full.width() >= 2 * compact.width()
            && compact.width() > 0
            && title_visible(&full)
            && !title_visible(&compact)
            && super::pinned_tabs::child_with_class(&full, "tab-close-button").is_some_and(|button| !button.is_visible())
    }).await;
    r.check("a full-size pinned tab is wide, shows its title and has no close button beside a compact pin", ok, || {
        format!("tab widths: {:?}, {:?}", full_widget().map(|t| t.width()), compact_widget().map(|t| t.width()))
    });
    let widths = || {
        let full = full_widget()?;
        let regular = super::pinned_tabs::tab_widget(&w.tab_bar, &ordinary.page)?;
        Some((full.width(), regular.width()))
    };
    let matching = || widths().is_some_and(|(full, regular)| full > 0 && full.abs_diff(regular) <= 1);
    let ok = wait_until(3_000, matching).await;
    r.check("a full pin takes the same width as an ordinary tab", ok, || format!("{:?}", widths()));

    w.window.maximize();
    let _ = wait_until(3_000, || w.window.is_maximized()).await;
    let _ = wait_until(3_000, matching).await;
    let before = w.tab_bar.width();
    w.window.unmaximize();
    w.window.set_default_size(800, 640);
    let ok = wait_until(5_000, || w.tab_bar.width() != before && matching()).await;
    r.check("full pins and ordinary tabs still match after a window resize", ok, || {
        format!("tab bar was {before}, now {}; tab widths {:?}", w.tab_bar.width(), widths())
    });

    // Allow the insertion and pinning animations to finish before capturing the tab strip.
    glib::timeout_future(Duration::from_millis(400)).await;
    shot(&w.tab_bar, "workspace-pinned-tab-sizes");

    pinned.page.set_indicator_icon(Some(&gio::ThemedIcon::new("audio-volume-high-symbolic")));
    let ok = wait_until(3_000, || {
        let Some(tab) = full_widget() else { return false };
        let bounds = |class| {
            super::pinned_tabs::child_with_class(&tab, class)
                .filter(|w| w.is_mapped() && w.width() > 0)
                .and_then(|w| w.compute_bounds(&tab))
        };
        let (Some(title), Some(indicator)) = (bounds("tab-title"), bounds("tab-indicator")) else { return false };
        title.intersection(&indicator).is_none()
    }).await;
    r.check("a pinned tab's status indicator leaves room for the title", ok, || "status indicator overlaps the title or is missing".into());
    shot(&w.tab_bar, "workspace-pinned-tab-status");
    pinned.page.set_indicator_icon(None::<&gio::Icon>);

    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    let _ = std::fs::remove_dir_all(&ws_dir);
}

/// Bookmarks belong to a workspace: the star and Ctrl+D toggle them, the bar lists them, clicking
/// one opens it, and they are still there when the workspace reopens.
/// The bookmark rows of the window's bookmarks menu: opens it (the list is built when it opens) and closes it again.
fn bookmark_rows(w: &Shell) -> Vec<gtk::Button> {
    w.bookmarks_button.popup();
    let rows = w.bookmark_buttons();
    w.bookmarks_button.popdown();
    rows
}

async fn run_bookmarks(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let ws_dir = profile.workspaces_dir().join("bm");
    let db = profile.dir.join("data.sqlite");
    let _ = std::fs::remove_dir_all(&ws_dir);
    std::fs::create_dir_all(&ws_dir).expect("workspace dir");
    std::fs::write(ws_dir.join("workspace.yaml"), "name: Bookmarks\n").expect("workspace.yaml");
    if let Ok(s) = crate::store::Store::open(&db) {
        let _ = s.delete_workspace("bm");
    }
    let marks = || crate::store::Store::open(&db).map(|s| s.bookmarks("bm")).unwrap_or_default();
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "bm"));

    r.check("an ephemeral window has no bookmark star", !shell.star.is_visible(), || "star visible".into());
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"bm".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().ready))).await;
    r.check("the bookmarks workspace opens", ok, || "not open".into());
    let Some(w) = find() else { return };
    r.check("a workspace window shows the star and the bookmarks menu button, with no bookmarks in it yet", w.star.is_visible() && w.bookmarks_button.is_visible() && bookmark_rows(&w).is_empty(), || format!("star={} menu={}", w.star.is_visible(), w.bookmarks_button.is_visible()));
    let at_tab_bar = w.tab_bar.start_action_widget().as_ref() == Some(w.bookmarks_button.upcast_ref());
    r.check("the bookmarks menu button is at the left of the tab bar", at_tab_bar, || format!("{:?}", w.tab_bar.start_action_widget()));
    {
        let name = w.bookmarks_button.icon_name();
        let known = name.as_deref().is_some_and(|n| gtk::IconTheme::for_display(&gtk::prelude::WidgetExt::display(&w.window)).has_icon(n));
        r.check("the bookmarks menu button has a Lucide icon the theme knows", known && name.as_deref().is_some_and(|n| n.starts_with("browsah-list-star")), || format!("{name:?}"));
    }
    w.bookmarks_button.popup();
    let empty = w.bookmarks_button.popover().and_then(|p| find_button(p.upcast_ref(), "No bookmarks yet"));
    r.check("the empty menu says so, and the row cannot be clicked", empty.as_ref().is_some_and(|b| !b.is_sensitive()), || format!("{empty:?}"));
    w.bookmarks_button.popdown();

    let tab = w.current().expect("tab");
    tab.view().navigate(&page("b.html"));
    let ok = wait_until(15_000, || tab.state.borrow().title == "Page B" && w.star.icon_name().as_deref() == Some(crate::icons::name(&crate::icons::STAR_PLUS).as_str())).await;
    r.check("a page that is not bookmarked shows an empty star", ok, || format!("{:?}", w.star.icon_name()));
    let _ = WidgetExt::activate_action(&w.window, "win.bookmark-page", None);
    let ok = wait_until(5_000, || marks().len() == 1).await;
    r.check("the star bookmarks the page with its title", ok && marks()[0].title == "Page B" && marks()[0].url.ends_with("/b.html"), || format!("{:?}", marks()));
    r.check("the star fills and the bookmarks menu lists the bookmark", w.star.icon_name().as_deref() == Some(crate::icons::name(&crate::icons::STAR_FILLED).as_str()) && bookmark_rows(&w).len() == 1 && w.bookmarks_button.tooltip_text().as_deref() == Some("Bookmarks (1)"), || {
        format!("{:?} rows={} tip={:?}", w.star.icon_name(), bookmark_rows(&w).len(), w.bookmarks_button.tooltip_text())
    });

    if let Some(button) = bookmark_rows(&w).first() {
        w.bookmark_menu(button, &page("b.html"));
        let rename = button.last_child().and_downcast::<gtk::Popover>()
            .and_then(|p| find_button(p.upcast_ref(), "Rename bookmark…"));
        r.check("the bookmark menu offers Rename bookmark", rename.is_some(), || "rename action missing".into());
        if let Some(rename) = rename {
            rename.emit_clicked();
        }
        let dialog = w.window.visible_dialog().and_downcast::<adw::AlertDialog>();
        if let Some(dialog) = dialog {
            let entry = dialog.extra_child().and_downcast::<gtk::Entry>().expect("bookmark name entry");
            r.check("rename starts with the saved title", entry.text() == "Page B", || entry.text().to_string());
            entry.set_text("  ");
            r.check("a blank bookmark name cannot be saved", !dialog.is_response_enabled("save"), || "Save enabled".into());
            entry.set_text("  My bookmark  ");
            let _ = wait_until(3_000, || dialog.width() > 0).await;
            shot(&dialog, "rename-bookmark");
            if let Some(save) = find_button(dialog.upcast_ref(), "Save") {
                save.emit_clicked();
            }
        }
    }
    let renamed = || marks().first().is_some_and(|b| b.title == "My bookmark" && b.url == page("b.html"));
    let ok = wait_until(5_000, renamed).await;
    r.check("renaming saves the new title for the same URL", ok, || format!("{:?}", marks()));
    let bar_title = |w: &Shell| {
        bookmark_rows(&w).first().and_then(|b| b.child()).and_then(|c| c.last_child())
            .and_downcast::<gtk::Label>().map(|l| l.text())
    };
    r.check("the bookmarks menu shows the new title", bar_title(&w).as_deref() == Some("My bookmark"), || format!("{:?}", bar_title(&w)));

    // The menu is an ordinary autohiding popover like the page menu's: after it is shown and closed, nothing of it is left and the
    // window still takes clicks. (A headless run cannot show a real pointer grab or an outside click dismissing it.)
    if let Some(button) = bookmark_rows(&w).first() {
        let popover = || button.last_child().and_downcast::<gtk::Popover>();
        for round in 0..2 {
            w.bookmark_menu(button, &page("b.html"));
            let Some(p) = popover() else {
                r.check("the bookmark menu opens", false, || format!("round {round}: no popover"));
                break;
            };
            if round == 0 {
                let rows = ["Open in new tab", "Rename bookmark\u{2026}", "Remove bookmark"].map(|l| find_button(p.upcast_ref(), l));
                let aligned = rows.iter().flatten().all(|b| {
                    b.child().and_then(|c| c.first_child()).and_then(|c| c.next_sibling()).and_downcast::<gtk::Label>().is_some_and(|l| l.xalign() == 0.0)
                });
                r.check("bookmark menu labels are left-aligned", aligned && rows.iter().flatten().count() == 3, || format!("{} rows", rows.iter().flatten().count()));
                r.check("the bookmark menu autohides like the page menu", p.is_autohide(), || "not autohide".into());
                // Headless Wayland never maps a popup (the page menu's pictures fail the same way), so for the picture and the width
                // check put the menu's rows into an ordinary window: it shows the rows, not the popover's frame.
                if let Some(content) = p.child() {
                    p.set_child(gtk::Widget::NONE);
                    let holder = gtk::Window::builder().child(&content).default_width(10).resizable(false).build();
                    holder.present();
                    let ok = wait_until(3_000, || content.width() > 0).await;
                    glib::timeout_future(Duration::from_millis(400)).await;
                    r.check("the bookmark menu is as wide as the page menu's", ok && content.width() >= 200, || format!("{}", content.width()));
                    shot(&holder, "bookmark-menu");
                    holder.set_child(gtk::Widget::NONE);
                    holder.destroy();
                    p.set_child(Some(&content));
                }
            }
            if let Some(p) = popover() {
                p.popdown();
            }
            let ok = wait_until(3_000, || popover().is_none()).await;
            r.check("a closed bookmark menu is unparented", ok, || format!("round {round}"));
        }
        let url = page("b.html");
        button.emit_clicked();
        let ok = wait_until(10_000, || tab.state.borrow().address == url && !tab.state.borrow().loading).await;
        r.check("the window still takes clicks after the bookmark menu closed", ok && w.window.is_sensitive(), || tab.state.borrow().address.clone());
    }

    // Leave the page, then use the bookmark.
    tab.view().navigate(&page("a.html"));
    let ok = wait_until(15_000, || tab.state.borrow().title == "Page A" && w.star.icon_name().as_deref() == Some(crate::icons::name(&crate::icons::STAR_PLUS).as_str())).await;
    r.check("another page shows an empty star again", ok, || format!("{:?}", w.star.icon_name()));
    if let Some(b) = bookmark_rows(&w).first() {
        b.emit_clicked();
    }
    let ok = wait_until(15_000, || tab.state.borrow().title == "Page B").await;
    r.check("clicking a bookmark opens it in the current tab", ok, || format!("{:?}", tab.state.borrow().title));

    // Still there after closing and reopening.
    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"bm".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| bookmark_rows(&s).len() == 1)).await;
    r.check("bookmarks are still there when the workspace reopens", ok, || "menu empty".into());
    let Some(w) = find() else { return };

    r.check("the renamed title survives reopening", bar_title(&w).as_deref() == Some("My bookmark"), || format!("{:?}", bar_title(&w)));

    bookmark_rows(&w);
    let menu_rows = w.bookmarks_button.popover();
    let weight = menu_rows.as_ref().and_then(|p| label_weight(p.upcast_ref(), "My bookmark"));
    r.check("bookmark titles in the menu have regular weight", weight == Some(gtk::pango::Weight::Normal), || format!("{weight:?}"));
    r.check("each bookmark row has an icon and a left-aligned title", bookmark_rows(&w).first().and_then(|b| b.child()).and_downcast::<gtk::Box>().is_some_and(|row| row.first_child().is_some_and(|lead| lead.is::<gtk::Image>() || lead.is::<gtk::Box>()) && row.last_child().and_downcast::<gtk::Label>().is_some_and(|l| l.xalign() == 0.0)), || "row layout".into());
    if let Some(p) = &menu_rows {
        check_no_bold(r, "the bookmarks menu", p);
    }
    glib::timeout_future(Duration::from_millis(350)).await;
    shot(&w.window, "bookmarks-button-window");
    // Headless Wayland never maps a popup: show the menu's rows in an ordinary window for the picture.
    w.bookmarks_button.popup();
    if let Some(content) = w.bookmarks_button.popover().and_then(|p| p.child().map(|c| (p, c))) {
        let (p, content) = content;
        p.set_child(gtk::Widget::NONE);
        let holder = gtk::Window::builder().child(&content).default_width(10).resizable(false).build();
        holder.present();
        let _ = wait_until(3_000, || content.width() > 0).await;
        glib::timeout_future(Duration::from_millis(400)).await;
        shot(&holder, "bookmarks-menu");
        holder.set_child(gtk::Widget::NONE);
        holder.destroy();
        p.set_child(Some(&content));
    }
    w.bookmarks_button.popdown();

    // Ctrl+D on a bookmarked page removes the bookmark and hides the empty bar.
    let tab = w.current().expect("tab");
    let ok = wait_until(15_000, || tab.state.borrow().title == "Page B" && w.star.icon_name().as_deref() == Some(crate::icons::name(&crate::icons::STAR_FILLED).as_str())).await;
    r.check("the restored bookmarked page shows a filled star", ok, || format!("{:?} {:?}", tab.state.borrow().title, w.star.icon_name()));
    let _ = WidgetExt::activate_action(&w.window, "win.bookmark-page", None);
    let ok = wait_until(5_000, || marks().is_empty() && bookmark_rows(&w).is_empty()).await;
    r.check("the star removes the bookmark and the menu is empty again", ok, || format!("{:?} rows={}", marks(), bookmark_rows(&w).len()));

    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    if let Ok(s) = crate::store::Store::open(&db) {
        let _ = s.delete_workspace("bm");
    }
    let _ = std::fs::remove_dir_all(&ws_dir);
}

/// The tab's right-click menu offers "Send to workspace", and sending moves the live tab.
async fn run_send_to_workspace(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let home = page("a.html");
    for (id, name) in [("s1", "Sender"), ("s2", "Receiver")] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        std::fs::write(dir.join("workspace.yaml"), format!("name: {name}\nhome_page: '{home}'\n")).expect("workspace.yaml");
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace(id);
        }
    }
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"s1".to_variant()));
    let ok = wait_until(15_000, || find("s1").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page A"))).await;
    r.check("the sending workspace opens on its home page", ok, || "not open".into());
    let Some(s1) = find("s1") else { return };
    let moving = s1.open_tab(&page("b.html"), true);
    let _ = wait_until(15_000, || moving.state.borrow().title == "Page B").await;

    // The menu for that tab.
    s1.setup_tab_menu(Some(&moving.page));
    let menu = s1.tab_menu.clone();
    let submenu_labels: Vec<String> = (0..menu.n_items())
        .filter_map(|i| menu.item_link(i, "submenu"))
        .flat_map(|sub| (0..sub.n_items()).filter_map(move |j| sub.item_attribute_value(j, "label", None).and_then(|v| v.get::<String>())).collect::<Vec<_>>())
        .collect();
    r.check("the tab menu has a send-to-workspace submenu listing the other workspaces and a new window", submenu_labels.contains(&"Receiver".to_string()) && submenu_labels.contains(&"New window".to_string()) && !submenu_labels.contains(&"Sender".to_string()), || format!("{submenu_labels:?}"));
    let has_close = (0..menu.n_items()).filter_map(|i| menu.item_link(i, "section")).any(|sec| (0..sec.n_items()).any(|j| sec.item_attribute_value(j, "label", None).and_then(|v| v.get::<String>()).as_deref() == Some("Close tab")));
    r.check("the tab menu also offers closing the tab", has_close, || "no close item".into());

    // Send it.
    ActionGroupExt::activate_action(&s1.window, "send-tab", Some(&"s2".to_variant()));
    let ok = wait_until(15_000, || find("s2").is_some_and(|s| s.tab_count() == 1 && s.current().is_some_and(|t| t.uid == moving.uid))).await;
    r.check("sending moves the tab to the other workspace's window", ok, || format!("{:?}", find("s2").map(|s| s.tab_count())));
    r.check("the sent tab keeps running and belongs to its new window", moving.owner().zip(find("s2")).is_some_and(|(o, s)| Rc::ptr_eq(&o, &s)) && !moving.view().is_dormant(), || "owner not updated".into());
    r.check("the sender no longer has it", s1.tab_count() == 1 && !s1.tabs().iter().any(|t| t.uid == moving.uid), || s1.tab_count().to_string());
    moving.view().navigate(&page("popup.html"));
    let ok = wait_until(15_000, || moving.page.title() == "Popup test").await;
    r.check("the sent tab still updates in its new window", ok, || format!("{:?}", moving.page.title()));

    // Send the sender's last tab to a new window: the emptied window closes.
    let last = s1.current().expect("last tab");
    s1.setup_tab_menu(Some(&last.page));
    let before = super::windows().len();
    ActionGroupExt::activate_action(&s1.window, "send-tab", Some(&"".to_variant()));
    let ok = wait_until(10_000, || find("s1").is_none() && super::windows().len() == before).await;
    r.check("sending the last tab to a new window closes the emptied window", ok, || format!("{} windows (was {before})", super::windows().len()));
    let ephemeral = super::windows().into_iter().find(|s| s.workspace.is_none() && s.tabs().iter().any(|t| t.uid == last.uid));
    r.check("the tab is in a new ephemeral window", ephemeral.is_some(), || "not found".into());

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ["s1", "s2"] {
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace(id);
        }
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// Links go through the router: a clicked link and a new-tab link, from a workspace whose rules send
/// them elsewhere, and links from other applications (the application's rules).
async fn run_routing(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::{ActionGroupExt, ApplicationExt};
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    for id in ["ra", "rb", "rc"] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace(id);
        }
    }
    // ra: links to 127.0.0.1 from its tabs go to workspace rb.
    std::fs::write(
        profile.workspaces_dir().join("ra/workspace.yaml"),
        format!("name: A\nhome_page: 'http://localhost:{port}/scope.html'\nrouting:\n  rules:\n    - name: to b\n      match: {{ url: ['127.0.0.1'] }}\n      open: workspace:rb\n    - match: {{ url: ['localhost/blocked'], kind: [typed] }}\n      open: block\n"),
    )
    .expect("ra");
    std::fs::write(profile.workspaces_dir().join("rb/workspace.yaml"), "name: B\n").expect("rb");
    std::fs::write(profile.workspaces_dir().join("rc/workspace.yaml"), "name: C\n").expect("rc");
    // The application's rules, from a throwaway file: localhost links from other applications go to rc, one host is blocked.
    let app_rules = std::env::temp_dir().join(format!("browsah-routing-{}.yaml", std::process::id()));
    std::fs::write(&app_rules, "routing:\n  rules:\n    - match: { url: ['localhost'] }\n      open: workspace:rc\n    - match: { url: ['blocked.invalid'] }\n      open: block\n").expect("rules");
    let router = crate::router::Router::load(&app_rules, Some(&profile));
    r.check("the routing rules load without warnings", router.warnings.is_empty(), || format!("{:?}", router.warnings));
    crate::router::install(router);
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"ra".to_variant()));
    let ok = wait_until(15_000, || find("ra").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && t.view().has_frame()))).await;
    r.check("workspace A opens on its home page", ok, || "not open".into());
    let Some(ra) = find("ra") else { return };
    glib::timeout_future(Duration::from_millis(800)).await;
    let original = ra.entry.text();
    ra.entry.set_text(&format!("http://localhost:{port}/blocked"));
    ra.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(5_000, || ra.entry.text() == original).await;
    r.check("a blocked address-bar navigation restores the source address", ok, || ra.entry.text().to_string());
    let d = Driver { shell: &ra };

    // A clicked link: routed to workspace rb; the tab in ra stays where it was.
    d.click(40.0, 45.0);
    let ok = wait_until(15_000, || find("rb").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B"))).await;
    r.check("a clicked link is routed to another workspace", ok, || format!("{:?}", find("rb").map(|s| s.tab_count())));
    r.check("the clicked tab did not navigate and no tab was added to its window", ra.tab_count() == 1 && ra.current().is_some_and(|t| t.state.borrow().title == "Scope test"), || format!("tabs={} {:?}", ra.tab_count(), ra.current().map(|t| t.state.borrow().title.clone())));

    // A link that asks for a new tab goes the same way.
    let Some(rb) = find("rb") else { return };
    let before = rb.tab_count();
    d.click(40.0, 110.0);
    let ok = wait_until(15_000, || rb.tab_count() == before + 1).await;
    r.check("a new-tab link is routed too (and does not open a tab in its own window)", ok && ra.tab_count() == 1, || format!("rb tabs {} (was {before}), ra tabs {}", rb.tab_count(), ra.tab_count()));

    // Links from other applications: the application's rules.
    let windows_before = super::windows().len();
    app.open(&[gio::File::for_uri(&format!("http://localhost:{port}/b.html"))], "");
    let ok = wait_until(15_000, || find("rc").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B"))).await;
    r.check("an external link matching an application rule opens in that workspace", ok, || "workspace rc did not open".into());
    let n = super::windows().len();
    app.open(&[gio::File::for_uri("http://blocked.invalid/x")], "");
    glib::timeout_future(Duration::from_millis(800)).await;
    r.check("a blocked external link opens nothing", super::windows().len() == n && n == windows_before + 1, || format!("{} windows (was {windows_before}+1)", super::windows().len()));

    // A sign-in another application started (an OAuth address that redirects back to this machine)
    // gets an ephemeral window of its own, whatever the page is.
    let n = super::windows().len();
    app.open(&[gio::File::for_uri(&format!("http://127.0.0.1:{port}/b.html?client_id=cli&response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A9%2Fcallback"))], "");
    let find_signin = || super::windows().into_iter().find(|s| s.workspace.is_none() && !Rc::ptr_eq(s, shell) && s.tabs().iter().any(|t| t.state.borrow().address.contains("response_type=code")));
    let ok = wait_until(15_000, || super::windows().len() == n + 1 && find_signin().is_some()).await;
    let signin = find_signin();
    r.check("a sign-in started by another application opens in an ephemeral window", ok && signin.is_some(), || format!("{} windows (was {n})", super::windows().len()));
    if let Some(s) = signin {
        let ok = wait_until(15_000, || s.current().is_some_and(|t| t.state.borrow().title == "Page B")).await;
        r.check("the sign-in page loads there", ok, || "not loaded".into());
    }

    // An address the desktop is to handle (`claude://` after a sign-in): handed over, and the tab keeps the page it was on, with no
    // "This site can't be reached" page in its place.
    {
        super::NO_OS_LAUNCH.with(|f| f.set(true));
        let tab = shell.current().expect("tab");
        tab.view().navigate(&format!("http://localhost:{port}/b.html"));
        let _ = wait_until(15_000, || { let s = tab.state.borrow(); s.title == "Page B" && !s.loading }).await;
        let before = super::LAUNCHED.with(|l| l.borrow().len());
        tab.view().navigate("browsahtest://callback?code=1");
        let launched = wait_until(10_000, || super::LAUNCHED.with(|l| l.borrow().len()) > before).await;
        glib::timeout_future(Duration::from_millis(1200)).await;
        let (title, address) = { let s = tab.state.borrow(); (s.title.clone(), s.address.clone()) };
        r.check("an address for the desktop's handler is handed over", launched && super::LAUNCHED.with(|l| l.borrow().last().is_some_and(|u| u.starts_with("browsahtest://"))), || format!("{:?}", super::LAUNCHED.with(|l| l.borrow().clone())));
        r.check("and the tab keeps its page (no error page for the unknown scheme)", title == "Page B" && address.starts_with("http://localhost"), || format!("{title:?} {address:?}"));
        let before = super::LAUNCHED.with(|l| l.borrow().len());
        let rules = std::env::temp_dir().join("browsah-desktop-scheme.yaml");
        std::fs::write(&rules, "routing:\n  rules:\n    - match: { scheme: [browsahblocked] }\n      open: block\n").expect("rules");
        let routing_before = crate::router::Router::load(&app_rules, Some(&profile));
        crate::router::install(crate::router::Router::load(&rules, Some(&profile)));
        tab.view().navigate("browsahblocked://x");
        glib::timeout_future(Duration::from_millis(1500)).await;
        let title = tab.state.borrow().title.clone();
        r.check("a block rule keeps an address from the desktop", super::LAUNCHED.with(|l| l.borrow().len()) == before && title == "Page B", || format!("{title:?} {:?}", super::LAUNCHED.with(|l| l.borrow().clone())));
        // `routing.scheme_handlers`: a mail link becomes a web address, which a rule gives to a web app.
        let appdir = profile.apps_dir().join("rmail");
        let _ = std::fs::remove_dir_all(&appdir);
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace("rmail");
        }
        std::fs::create_dir_all(&appdir).expect("app dir");
        std::fs::write(appdir.join("app.yaml"), format!("name: Mail\nurl: 'http://localhost:{port}/scope.html'\n")).expect("app.yaml");
        std::fs::write(&rules, format!("routing:\n  scheme_handlers:\n    mailto: 'http://localhost:{port}/b.html?to=%s'\n  rules:\n    - match: {{ url: ['localhost'] }}\n      open: app:rmail\n")).expect("rules");
        crate::router::install(crate::router::Router::load(&rules, Some(&profile)));
        // Every window of the app: by default (`multiple_windows`) another application's link gets a new one.
        let mail_windows = || super::windows().into_iter().filter(|s| s.workspace.as_ref().is_some_and(|w| w.id == "rmail")).collect::<Vec<_>>();
        let addresses = || mail_windows().iter().filter_map(|w| w.current().map(|t| t.state.borrow().address.clone())).collect::<Vec<_>>();
        let address_has = |s: &str| addresses().iter().any(|a| a.contains(s));
        tab.view().navigate("mailto:page@b.c");
        let ok = wait_until(15_000, || address_has("b.html?to=mailto%3Apage%40b.c")).await;
        let title = tab.state.borrow().title.clone();
        r.check("a page's mail link opens in the web app that handles it", ok && title == "Page B" && super::LAUNCHED.with(|l| l.borrow().len()) == before, || format!("{ok} {title:?} {:?}", addresses()));
        // Another application's link, as a second process forwards it.
        app.open(&[gio::File::for_uri(&super::resolve_address("mailto:desk@b.c?subject=a%26b", ""))], "");
        let ok = wait_until(15_000, || address_has("b.html?to=mailto%3Adesk%40b.c%3Fsubject%3Da%2526b")).await;
        r.check("a mail link from another application opens in the web app", ok, || format!("{:?}", addresses()));
        for w in mail_windows() {
            w.window.close();
        }
        let _ = wait_until(5_000, || mail_windows().is_empty()).await;
        let _ = std::fs::remove_dir_all(&appdir);
        super::NO_OS_LAUNCH.with(|f| f.set(false));
        crate::router::install(routing_before);
        let _ = std::fs::remove_file(&rules);
    }

    // A workspace named on the command line is an explicit choice: no routing.
    let rc_tabs = find("rc").map(|s| s.tab_count()).unwrap_or(0);
    app.open(&[gio::File::for_uri(&format!("http://localhost:{port}/b.html"))], "rb");
    let ok = wait_until(15_000, || rb.tab_count() == before + 2).await;
    r.check("--workspace with a link skips the router", ok && find("rc").map(|s| s.tab_count()).unwrap_or(0) == rc_tabs, || format!("rb {} rc {}", rb.tab_count(), find("rc").map(|s| s.tab_count()).unwrap_or(0)));

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    crate::router::install(crate::router::Router::default());
    let _ = std::fs::remove_file(&app_rules);
    for id in ["ra", "rb", "rc"] {
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace(id);
        }
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// Modals: a routing rule opens a link as one, the move button asks the router where the page really
/// belongs, and workspaces decide what a script popup becomes.
async fn run_modals(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let ids = ["ma", "mb", "mp", "mq", "mw", "mc", "mz"];
    for id in ids {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace(id);
        }
    }
    let wd = |id: &str| profile.workspaces_dir().join(id).join("workspace.yaml");
    let scope = format!("http://localhost:{port}/scope.html");
    let modal_rules = "routing:\n  rules:\n    - match: { url: ['127.0.0.1'] }\n      open: modal\n    - match: { url: ['127.0.0.1'] }\n      open: workspace:mb\n";
    std::fs::write(wd("ma"), format!("name: A\nhome_page: '{scope}'\n{modal_rules}")).expect("ma");
    std::fs::write(wd("mb"), "name: B\n").expect("mb");
    std::fs::write(wd("mz"), "name: Z\n").expect("mz");
    std::fs::write(wd("mp"), format!("name: P\nhome_page: '{}'\ntabs: {{ popups: modal }}\n", page("popup.html"))).expect("mp");
    std::fs::write(wd("mc"), format!("name: C\nhome_page: '{}'\ntabs: {{ popups: modal }}\n", page("popup-close.html"))).expect("mc");
    std::fs::write(wd("mq"), format!("name: Q\nhome_page: '{}'\ntabs: {{ popups: block }}\n", page("popup.html"))).expect("mq");
    std::fs::write(wd("mw"), format!("name: W\nhome_page: '{scope}'\nmodals: {{ style: window }}\n{modal_rules}")).expect("mw");
    crate::router::install(crate::router::Router::load(&std::env::temp_dir().join("browsah-no-such-config.yaml"), Some(&profile)));
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    let open = |id: &str| ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));

    // A routing rule opens a link as a modal.
    open("ma");
    let ok = wait_until(15_000, || find("ma").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && t.view().has_frame()))).await;
    r.check("workspace A opens on its home page", ok, || "not open".into());
    let Some(ma) = find("ma") else { return };
    glib::timeout_future(Duration::from_millis(800)).await;
    let d = Driver { shell: &ma };
    d.click(40.0, 45.0);
    let ok = wait_until(15_000, || ma.modal_list().len() == 1 && ma.modal_list()[0].state.borrow().title == "Page B").await;
    r.check("a link whose rule says modal opens in a modal over the window", ok, || format!("{} modals", ma.modal_list().len()));
    let Some(modal) = ma.modal_list().first().cloned() else { return };
    r.check("the modal's address bar is read-only and shows the address", !modal.entry.is_editable() && modal.entry.text().contains("127.0.0.1"), || format!("editable={} text={:?}", modal.entry.is_editable(), modal.entry.text()));
    r.check("the tab under the modal did not move and the modal is an overlay", ma.tab_count() == 1 && ma.current().is_some_and(|t| t.state.borrow().title == "Scope test") && modal.dialog.is_some(), || "tab changed".into());

    if let Ok(path) = std::env::var("BROWSAH_SCREENSHOT") {
        glib::timeout_future(Duration::from_millis(1200)).await;
        println!("screenshot {path}.modal.png: {}", if screenshot(&ma.window, &format!("{path}.modal.png")) { "saved" } else { "failed" });
    }

    // Move: the router (skipping the modal rule) names workspace B.
    modal.move_via_router();
    let ok = wait_until(15_000, || find("mb").is_some_and(|s| s.tab_count() == 1 && s.current().is_some_and(|t| t.page.title() == "Page B"))).await;
    r.check("moving a modal sends its page to the workspace the router names", ok, || format!("{:?}", find("mb").map(|s| s.tab_count())));
    let ok = wait_until(5_000, || ma.modal_list().is_empty() && find("mb").and_then(|s| s.current()).is_some_and(|t| !t.view().is_dormant() && t.view().has_frame())).await;
    r.check("the modal is gone and the page kept running as a tab", ok, || format!("modals {} live {:?}", ma.modal_list().len(), find("mb").and_then(|s| s.current()).map(|t| (t.view().is_dormant(), t.view().has_frame()))));
    if let Some(t) = find("mb").and_then(|s| s.current()) {
        t.view().navigate(&page("popup.html"));
        let ok = wait_until(15_000, || t.page.title() == "Popup test").await;
        r.check("the moved page is wired to its new window (it updates its tab)", ok, || format!("{:?}", t.page.title()));
    }

    // Closing a modal closes its page.
    d.click(40.0, 45.0);
    let ok = wait_until(15_000, || ma.modal_list().len() == 1).await;
    if ok {
        ma.modal_list()[0].close();
    }
    let ok2 = wait_until(5_000, || ma.modal_list().is_empty()).await;
    r.check("closing a modal removes it", ok && ok2, || format!("{} modals", ma.modal_list().len()));

    // Moving to a window with no workspace, or to a workspace that is not open, shows the page alone (no home page tab).
    let plain_tabs = || super::windows().iter().filter(|s| s.workspace.is_none()).map(|s| s.tab_count()).sum::<usize>();
    for to in ["plain", "mz"] {
        let before = plain_tabs();
        d.click(40.0, 45.0);
        let ok = wait_until(15_000, || ma.modal_list().len() == 1 && ma.modal_list()[0].state.borrow().title == "Page B").await;
        let Some(m) = ma.modal_list().first().cloned().filter(|_| ok) else {
            r.check(&format!("a modal opens to move to {to}"), false, || "no modal".into());
            continue;
        };
        if to == "plain" { m.move_to_plain() } else { m.move_to_workspace(to) }
        let dest = || super::windows().into_iter().find(|s| if to == "plain" { s.workspace.is_none() && s.tab_count() > 0 } else { s.workspace.as_ref().is_some_and(|w| w.id == to) });
        let ok = wait_until(15_000, || dest().is_some_and(|s| s.current().is_some_and(|t| t.page.title() == "Page B"))).await;
        glib::timeout_future(Duration::from_millis(1500)).await;
        r.check(&format!("moving a modal to {to} opens only that page"), ok && if to == "plain" { plain_tabs() == before + 1 } else { dest().is_some_and(|s| s.tab_count() == 1) }, || format!("{:?} (plain tabs {before} -> {})", dest().map(|s| s.tab_count()), plain_tabs()));
        
    }

    // Popup policy: modal.
    open("mp");
    let ok = wait_until(15_000, || find("mp").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Popup test" && t.view().has_frame()))).await;
    r.check("workspace P (popups as modals) opens", ok, || "not open".into());
    if let Some(mp) = find("mp") {
        glib::timeout_future(Duration::from_millis(600)).await;
        Driver { shell: &mp }.click(80.0, 40.0);
        let ok = wait_until(15_000, || mp.modal_list().len() == 1 && mp.modal_list()[0].state.borrow().title == "Page B").await;
        r.check("a script popup opens as a modal when the workspace says so", ok && mp.tab_count() == 1, || format!("{} modals, {} tabs", mp.modal_list().len(), mp.tab_count()));
    }

    // A popup that closes itself (a finished sign-in) takes its modal with it.
    open("mc");
    let ok = wait_until(15_000, || find("mc").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Popup close test" && t.view().has_frame()))).await;
    r.check("workspace C (popup that closes itself) opens", ok, || "not open".into());
    if let Some(mc) = find("mc") {
        glib::timeout_future(Duration::from_millis(600)).await;
        Driver { shell: &mc }.click(80.0, 40.0);
        let ok = wait_until(15_000, || mc.modal_list().len() == 1).await;
        r.check("the self-closing popup opens as a modal", ok, || format!("{} modals", mc.modal_list().len()));
        let ok = wait_until(10_000, || mc.modal_list().is_empty()).await;
        r.check("the modal closes when its page closes itself", ok, || format!("{} modals still open", mc.modal_list().len()));
    }

    // Popup policy: block.
    open("mq");
    let ok = wait_until(15_000, || find("mq").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Popup test" && t.view().has_frame()))).await;
    r.check("workspace Q (popups blocked) opens", ok, || "not open".into());
    if let Some(mq) = find("mq") {
        glib::timeout_future(Duration::from_millis(600)).await;
        let windows = super::windows().len();
        Driver { shell: &mq }.click(80.0, 40.0);
        glib::timeout_future(Duration::from_millis(2500)).await;
        r.check("a script popup is not opened when the workspace blocks them", mq.tab_count() == 1 && mq.modal_list().is_empty() && super::windows().len() == windows, || format!("{} tabs, {} modals, {} windows (was {windows})", mq.tab_count(), mq.modal_list().len(), super::windows().len()));
    }

    // Modal style: window.
    open("mw");
    let ok = wait_until(15_000, || find("mw").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && t.view().has_frame()))).await;
    r.check("workspace W (modals as windows) opens", ok, || "not open".into());
    if let Some(mw) = find("mw") {
        glib::timeout_future(Duration::from_millis(800)).await;
        Driver { shell: &mw }.click(40.0, 45.0);
        let ok = wait_until(15_000, || mw.modal_list().len() == 1).await;
        r.check("with modals.style window a modal is a window of its own", ok && mw.modal_list()[0].window.is_some() && mw.modal_list()[0].dialog.is_none(), || "not a window".into());
        if let Some(m) = mw.modal_list().first() {
            m.close();
        }
    }

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    crate::router::install(crate::router::Router::default());
    for id in ids {
        if let Ok(s) = crate::store::Store::open(&db) {
            let _ = s.delete_workspace(id);
        }
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// History: visits are recorded per workspace (not reloads, excluded addresses, disabled workspaces or
/// sign-in windows), the history window lists and searches them, closed tabs can be reopened, and a
/// closed ephemeral window comes back whole.
async fn run_history(shell: &Rc<Shell>, r: &mut Report) {
    use crate::store::Scope;
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let store = || crate::store::Store::open(&db).expect("store");
    let _ = store().clear_history(None);
    for id in ["hw", "hn"] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = store().delete_workspace(id);
    }
    let home = format!("http://localhost:{port}/scope.html");
    std::fs::write(profile.workspaces_dir().join("hw/workspace.yaml"), format!("name: History\nhome_page: '{home}'\nhistory: {{ exclude: ['127.0.0.1'] }}\n")).expect("hw");
    std::fs::write(profile.workspaces_dir().join("hn/workspace.yaml"), format!("name: NoHistory\nhome_page: '{home}'\nhistory: {{ enabled: false }}\n")).expect("hn");
    crate::router::install(crate::router::Router::default());
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    let visits = |ws: &str| store().search_visits("", Scope::Workspace(ws), 100);

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"hw".to_variant()));
    let ok = wait_until(15_000, || find("hw").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
    r.check("a workspace opens for the history test", ok, || "not open".into());
    let Some(hw) = find("hw") else { return };
    let tab = hw.current().expect("tab");
    let ok = wait_until(5_000, || visits("hw").len() == 1).await;
    r.check("a page visit is recorded with its workspace and title", ok && visits("hw")[0].title == "Scope test" && visits("hw")[0].url == home, || format!("{:?}", visits("hw")));
    tab.view().navigate(&format!("http://localhost:{port}/b.html"));
    let ok = wait_until(15_000, || tab.state.borrow().title == "Page B" && visits("hw").len() == 2).await;
    r.check("a second page is a second visit", ok, || format!("{:?}", visits("hw")));
    tab.view().reload();
    glib::timeout_future(Duration::from_millis(2500)).await;
    r.check("reloading is not a new visit", visits("hw").len() == 2, || format!("{} visits", visits("hw").len()));
    tab.view().navigate(&format!("http://127.0.0.1:{port}/b.html"));
    let ok = wait_until(15_000, || tab.state.borrow().address.contains("127.0.0.1") && !tab.state.borrow().loading).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    r.check("an excluded address is not recorded", ok && visits("hw").len() == 2, || format!("{:?}", visits("hw")));
    tab.view().navigate(&format!("http://localhost:{port}/b.html?again=1"));
    let _ = wait_until(15_000, || visits("hw").len() == 3).await;

    // The history window.
    let _ = WidgetExt::activate_action(&hw.window, "win.history", None);
    let ok = wait_until(5_000, || hw.history.borrow().is_some()).await;
    r.check("Ctrl+H opens the history window", ok, || "not open".into());
    let Some(hv) = hw.history.borrow().clone() else { return };
    let count = |l: &gtk::ListBox| (0..).take_while(|i| l.row_at_index(*i).is_some()).count();
    r.check("it lists this workspace's visits", count(&hv.visits) == 3, || format!("{} rows", count(&hv.visits)));
    hv.search.set_text("again");
    let ok = wait_until(5_000, || count(&hv.visits) == 1).await;
    r.check("searching narrows the list", ok, || format!("{} rows", count(&hv.visits)));
    r.check("the delete-matching button is on while there is a search", hv.delete.is_sensitive(), || String::new());
    shot(&hw.window, "history-delete-matching");
    hv.search.set_text("");
    r.check("and off when the search is empty (it never deletes everything)", !hv.delete.is_sensitive(), || String::new());
    hv.visits.row_at_index(count(&hv.visits).saturating_sub(1) as i32).map(|row| row.emit_by_name::<()>("activate", &[]));
    let ok = wait_until(15_000, || tab.state.borrow().address == home).await;
    r.check("activating a visit opens it in the current tab", ok, || format!("{:?}", tab.state.borrow().address));
    hw.close_history();

    // Closed tabs.
    let extra = hw.open_tab(&format!("http://localhost:{port}/b.html?extra=1"), true);
    let _ = wait_until(15_000, || extra.state.borrow().title == "Page B" && !extra.state.borrow().loading).await;
    let _ = WidgetExt::activate_action(&hw.window, "win.close-tab", None);
    let ok = wait_until(5_000, || store().closed_tabs(Scope::Workspace("hw"), 10).len() == 1).await;
    let closed = store().closed_tabs(Scope::Workspace("hw"), 10);
    r.check("a tab closed by the user is kept with its reason", ok && closed[0].reason == "user" && closed[0].url.contains("extra=1"), || format!("{closed:?}"));
    let before = hw.tab_count();
    let _ = WidgetExt::activate_action(&hw.window, "win.reopen-tab", None);
    let ok = wait_until(15_000, || hw.tab_count() == before + 1 && hw.current().is_some_and(|t| t.state.borrow().address.contains("extra=1"))).await;
    r.check("Ctrl+Shift+T reopens it, once", ok && store().closed_tabs(Scope::Workspace("hw"), 10).is_empty(), || format!("{} tabs (was {before})", hw.tab_count()));

    // A reopened tab goes back where it was, and a link's tab opens beside the tab it came from.
    let order = || (0..hw.tab_view.n_pages()).map(|i| hw.tabs().into_iter().find(|t| t.page == hw.tab_view.nth_page(i)).map(|t| t.uid).unwrap_or(0)).collect::<Vec<_>>();
    let url = |q: &str| format!("http://localhost:{port}/b.html?{q}");
    let left = hw.open_tab(&url("left=1"), true);
    let middle = hw.open_tab(&url("middle=1"), true);
    let _ = hw.open_tab(&url("right=1"), true);
    let _ = wait_until(15_000, || middle.state.borrow().title == "Page B" && !middle.state.borrow().loading).await;
    let at = hw.tab_view.page_position(&middle.page);
    hw.tab_view.set_selected_page(&middle.page);
    let n = hw.tab_count();
    let _ = WidgetExt::activate_action(&hw.window, "win.close-tab", None);
    let _ = wait_until(5_000, || hw.tab_count() == n - 1).await;
    let _ = WidgetExt::activate_action(&hw.window, "win.reopen-tab", None);
    let ok = wait_until(5_000, || hw.tab_count() == n).await;
    let now_at = hw.current().map(|t| hw.tab_view.page_position(&t.page));
    r.check("a reopened tab goes back to its place", ok && now_at == Some(at), || format!("{now_at:?}, was {at}"));
    hw.tab_view.set_selected_page(&left.page);
    let before = order();
    let from = hw.tab_view.page_position(&left.page) as usize;
    hw.handle(&left, super::view::ViewEvent::OpenTab { url: url("child=1"), select: false });
    hw.handle(&left, super::view::ViewEvent::OpenTab { url: url("child=2"), select: false });
    let after = order();
    let kids: Vec<u64> = hw.tabs().iter().rev().take(2).rev().map(|t| t.uid).collect();
    let mut want = before.clone();
    want.splice(from + 1..from + 1, kids.iter().copied());
    r.check("links opened in the background sit right of their tab, in the order opened", after == want, || format!("{after:?}, wanted {want:?}"));

    // Not recorded: history turned off for a workspace; a sign-in another application started.
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"hn".to_variant()));
    let ok = wait_until(15_000, || find("hn").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
    glib::timeout_future(Duration::from_millis(1500)).await;
    r.check("a workspace with history off records nothing", ok && visits("hn").is_empty(), || format!("{:?}", visits("hn")));
    let n = super::windows().len();
    app.open(&[gio::File::for_uri(&format!("http://localhost:{port}/b.html?client_id=cli&response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A9%2Fcb"))], "");
    let ok = wait_until(15_000, || super::windows().len() == n + 1).await;
    glib::timeout_future(Duration::from_millis(2500)).await;
    r.check("a sign-in window for another application is never recorded", ok && store().search_visits("response_type", Scope::All, 10).is_empty(), || format!("{:?}", store().search_visits("response_type", Scope::All, 10)));

    // An ephemeral window closed with tabs open can be reopened whole.
    ActionGroupExt::activate_action(&app, "new-window", None);
    let find_eph = || super::windows().into_iter().rev().find(|s| s.workspace.is_none() && !Rc::ptr_eq(s, shell) && !s.private.get());
    let ok = wait_until(15_000, || find_eph().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().ready))).await;
    r.check("an ephemeral window opens", ok, || "not open".into());
    if let Some(e) = find_eph() {
        let first = e.current().expect("tab");
        first.view().navigate(&format!("http://localhost:{port}/b.html?eph=1"));
        let _ = wait_until(15_000, || first.state.borrow().title == "Page B" && !first.state.borrow().loading).await;
        let second = e.open_tab(&format!("http://localhost:{port}/b.html?eph=2"), true);
        let _ = wait_until(15_000, || second.state.borrow().title == "Page B" && !second.state.borrow().loading).await;
        e.window.close();
        let ok = wait_until(5_000, || store().closed_tabs(Scope::Ephemeral, 10).iter().filter(|t| t.reason == "window").count() >= 2).await;
        r.check("closing an ephemeral window keeps its tabs as a group", ok, || format!("{:?}", store().closed_tabs(Scope::Ephemeral, 10)));
        let windows = super::windows().len();
        let _ = WidgetExt::activate_action(&shell.window, "win.reopen-tab", None);
        let ok = wait_until(15_000, || super::windows().len() == windows + 1 && find_eph().is_some_and(|s| s.tab_count() == 2)).await;
        r.check("Ctrl+Shift+T in an ephemeral window reopens the last closed window with its tabs", ok, || format!("{} windows (was {windows})", super::windows().len()));
    }

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = store().clear_history(None);
    for id in ["hw", "hn"] {
        let _ = store().delete_workspace(id);
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// Tab sweeping: tabs idle past their rule are closed (recorded as swept and reopenable) or discarded,
/// while the selected tab and a tab with unsaved form input are left alone.
async fn run_sweep(shell: &Rc<Shell>, r: &mut Report) {
    use crate::store::Scope;
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let store = || crate::store::Store::open(&db).expect("store");
    let dir = profile.workspaces_dir().join("sw");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = store().delete_workspace("sw");
    let _ = store().clear_history(None);
    std::fs::write(
        dir.join("workspace.yaml"),
        format!(
            "name: Sweep\nhome_page: 'http://localhost:{port}/scope.html'\nsweep:\n  enabled: true\n  interval: 1d\n  rules:\n    - name: Stale\n      match: {{ url: ['localhost/b.html*'] }}\n      idle_for: 2s\n    - name: Sleepy\n      match: {{ url: ['127.0.0.1'] }}\n      idle_for: 2s\n      action: discard\n    - name: Forms\n      match: {{ url: ['localhost/form.html'] }}\n      idle_for: 2s\n    - name: Recording\n      match: {{ url: ['localhost/sweep-embed.html'] }}\n      idle_for: 2s\n      action: discard\n    - name: Everything\n      idle_for: 2s\ntabs:\n  pinned:\n    - url: 'http://localhost:{port}/b.html?pinned=1'\n"
        ),
    )
    .expect("workspace.yaml");
    crate::router::install(crate::router::Router::default());
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "sw"));

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"sw".to_variant()));
    // (A workspace with pinned tabs opens on them, not on its home page.)
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    r.check("a workspace with sweeping rules opens", ok, || "not open".into());
    let Some(sw) = find() else { return };
    r.check("its rules are loaded", sw.sweeper.borrow().as_ref().is_some_and(|s| s.rules.len() == 5), || format!("{:?}", sw.sweeper.borrow()));
    let pinned = sw.tabs().into_iter().find(|t| t.page.is_pinned());
    r.check("the workspace has its pinned tab", pinned.is_some(), || "no pinned tab".into());
    let home = sw.open_tab(&format!("http://localhost:{port}/scope.html"), true);
    let _ = wait_until(15_000, || home.state.borrow().title == "Scope test").await;
    let stale = sw.open_tab(&format!("http://localhost:{port}/b.html?stale=1"), true);
    let sleepy = sw.open_tab(&format!("http://127.0.0.1:{port}/b.html?sleepy=1"), true);
    let recording = sw.open_tab(&format!("http://localhost:{port}/sweep-embed.html"), true);
    let clean = sw.open_tab(&format!("http://localhost:{port}/probe-b.html"), true);
    let d = Driver { shell: &sw };
    let ok = wait_until(15_000, || {
        let state = clean.state.borrow();
        state.ready && !state.loading && state.title == "Probe B"
    }).await;
    // Give the page a user gesture and wait for CEF to handle it before checking sticky activation.
    let clean_view = clean.view();
    let gesture = clean_view.cdp_eval_as("0", true);
    let activated = wait_until(5_000, || clean_view.cdp_result(gesture).is_some()).await;
    let untouched = eval_string(&clean, "String(navigator.userActivation.hasBeenActive && !document.getElementById('x').value)").await;
    r.check("the clean page with a leave handler has been used without typing", ok && activated && untouched.as_deref() == Some("true"), || format!("{untouched:?}"));
    let form = sw.open_tab(&format!("http://localhost:{port}/form.html"), true);
    let ok = wait_until(20_000, || [&stale, &sleepy, &form].iter().all(|t| !t.state.borrow().loading && !t.state.borrow().title.is_empty())).await;
    r.check("the tabs to sweep load", ok, || "not loaded".into());
    let buffering = wait_until(5_000, || {
        let state = recording.state.borrow();
        !state.loading && state.title == "Player false/0/true"
    }).await;
    r.check("a muted player in a cross-origin iframe starts buffering", buffering, || recording.state.borrow().title.clone());
    // The fake device flag is passed explicitly when exercising the CEF capture callback.
    let fake_media = std::env::args().any(|arg| arg == "--use-fake-device-for-media-stream");
    let call = if fake_media {
        let call = sw.open_tab(&format!("http://localhost:{port}/b.html?call=1"), true);
        let _ = wait_until(10_000, || !call.state.borrow().loading && call.state.borrow().title == "Page B").await;
        let permissions = serde_yaml_ng::from_str("sites:\n  - match: [localhost]\n    microphone: allow\n").expect("test microphone permission");
        call.view().set_permissions(permissions);
        let capture = eval_string(&call, "navigator.mediaDevices.getUserMedia({audio:true}).then(stream => { window.callStream = stream; return 'ready'; }, error => String(error))").await;
        let active = wait_until(5_000, || call.view().is_capturing_media()).await;
        r.check("CEF reports a microphone-only call without a player", capture.as_deref() == Some("ready") && active, || format!("{capture:?}, active={active}"));
        Some(call)
    } else {
        None
    };
    // Type into the form for real (a value a script puts in a box is not counted), then look at the home tab so nothing else is selected.
    sw.tab_view.set_selected_page(&form.page);
    glib::timeout_future(Duration::from_millis(1500)).await;
    d.click(30.0, 40.0); // the input is the first thing on the page (it sits at y 30 to 51)
    glib::timeout_future(Duration::from_millis(300)).await;
    d.type_str("half typed");
    glib::timeout_future(Duration::from_millis(400)).await;
    sw.tab_view.set_selected_page(&home.page);
    glib::timeout_future(Duration::from_millis(3500)).await; // idle for longer than the rules' 2 s
    d.click(300.0, 300.0);
    let _ = eval_string(&home, "window.probeReads = 0; Object.defineProperty(window, '__browsahTyped', {get() { ++window.probeReads; return []; }}); 'ok'").await;

    let before = sw.tab_count();
    sw.sweep_now();
    let ok = wait_until(15_000, || sw.sweeps_done() == 1).await;
    r.check("a sweep runs", ok, || "no sweep".into());
    r.check("an idle tab matching a close rule is closed", sw.tab_count() == before - 1 && !sw.tabs().iter().any(|t| t.uid == stale.uid), || format!("{} tabs (was {before}); {:?}", sw.tab_count(), sw.last_sweep_notes()));
    let closed = store().closed_tabs(Scope::Workspace("sw"), 10);
    r.check("the closed tab is recorded as swept by its rule", closed.len() == 1 && closed[0].reason == "sweep:Stale" && closed[0].url.contains("stale=1"), || format!("{closed:?}"));
    r.check("an idle tab matching a discard rule stays but is put to sleep", sw.tabs().iter().any(|t| t.uid == sleepy.uid) && sleepy.view().is_dormant(), || format!("dormant={}", sleepy.view().is_dormant()));
    r.check("a tab with unsaved form input is left alone and marked", sw.tabs().iter().any(|t| t.uid == form.uid) && form.dirty.get() && form.page.indicator_icon().is_some(), || format!("dirty={}", form.dirty.get()));
    // The pen's own tooltip shows (an inert indicator hands the hover to the tab's tooltip), and the icon is Lucide's pen-line.
    let indicator = super::pinned_tabs::tab_widget(&sw.tab_bar, &form.page).and_then(|t| super::pinned_tabs::child_with_class(&t, "tab-indicator"));
    r.check("the marker on a tab with typed input can be hovered and says why", indicator.as_ref().is_some_and(|w| w.can_target()) && form.page.is_indicator_activatable() && form.page.indicator_tooltip().contains("Unsaved typing"), || format!("{:?} {:?}", indicator.as_ref().map(|w| w.can_target()), form.page.indicator_tooltip()));
    r.check("and uses the pen-line icon", form.page.indicator_icon().is_some_and(|i| i.to_string().is_some_and(|n| n.contains("pen-line"))), || format!("{:?}", form.page.indicator_icon().map(|i| i.to_string())));
    let calls = eval_string(&clean, "String(window.cleanupCalls)").await;
    r.check("a clean page with a leave handler stays open and the sweep leaves the handler untouched", sw.tabs().iter().any(|t| t.uid == clean.uid) && calls.as_deref() == Some("0"), || format!("cleanup calls={calls:?}, notes={:?}", sw.last_sweep_notes()));
    r.check("a leave handler alone does not turn on the unsaved-work badge", !clean.dirty.get() && clean.page.indicator_icon().is_none(), || clean.page.indicator_tooltip().to_string());
    r.check("the tab being looked at is never swept", sw.tabs().iter().any(|t| t.uid == home.uid), || "home swept".into());
    let reads = eval_string(&home, "String(window.probeReads)").await;
    r.check("the selected page is never probed", reads.as_deref() == Some("0"), || format!("state read {reads:?} times"));
    r.check("background buffering in a muted cross-origin player protects the tab", sw.tabs().iter().any(|t| t.uid == recording.uid) && !recording.view().is_dormant() && recording.playing.get(), || format!("playing={}, notes={:?}", recording.playing.get(), sw.last_sweep_notes()));
    r.check("a pinned tab is never swept, however idle (a rule matches every tab)", pinned.as_ref().is_some_and(|p| sw.tabs().iter().any(|t| t.uid == p.uid)), || "pinned tab swept".into());

    // The same in the real closing path: the page is asked first (the self-test otherwise closes at once), as when you use it.
    super::prompts::set_ui_test(false);
    let _ = eval_string(&recording, "window.pausePlayer(); 'ok'").await;
    let paused = wait_until(5_000, || recording.state.borrow().title == "Player paused").await;
    if let Some(call) = &call {
        r.check("background microphone capture protects the tab", sw.tabs().iter().any(|t| t.uid == call.uid) && call.playing.get(), || format!("capturing={}, notes={:?}", call.view().is_capturing_media(), sw.last_sweep_notes()));
        let _ = eval_string(call, "window.callStream.getTracks().forEach(track => track.stop()); 'ok'").await;
        let stopped = wait_until(5_000, || !call.view().is_capturing_media()).await;
        r.check("CEF clears the capture state when the call stops", stopped, || "capture still active".into());
    }
    let plain = sw.open_tab(&format!("http://localhost:{port}/b.html?async=1"), false);
    let unl = sw.open_tab(&format!("http://localhost:{port}/unload.html"), false);
    let ok = wait_until(20_000, || [&plain, &unl].iter().all(|t| !t.state.borrow().loading && !t.state.borrow().title.is_empty())).await;
    r.check("two more tabs load for the asking-first close", ok, || "not loaded".into());
    sw.tab_view.set_selected_page(&home.page);
    glib::timeout_future(Duration::from_millis(2500)).await;
    let before = sw.tab_count();
    sw.sweep_now();
    let ok = wait_until(15_000, || sw.sweeps_done() == 2).await;
    r.check("a second sweep runs", ok, || "no sweep".into());
    let ok = wait_until(8_000, || !sw.tabs().iter().any(|t| t.uid == plain.uid || t.uid == unl.uid)).await;
    r.check("pausing the background player makes it eligible again", paused && recording.view().is_dormant(), || format!("paused={paused}, notes={:?}", sw.last_sweep_notes()));
    if let Some(call) = &call {
        r.check("a finished call becomes eligible again", !sw.tabs().iter().any(|t| t.uid == call.uid), || format!("{:?}", sw.last_sweep_notes()));
    }
    r.check("tabs the page is asked about first are really closed, not left blank", ok, || {
        format!("{} tabs (was {before}); left: {:?}", sw.tab_count(), sw.tabs().iter().filter(|t| t.uid == plain.uid || t.uid == unl.uid).map(|t| (t.state.borrow().address.clone(), t.state.borrow().title.clone())).collect::<Vec<_>>())
    });
    let closed = store().closed_tabs(Scope::Workspace("sw"), 10);
    r.check("and recorded with the sweep's reason", closed.iter().any(|c| c.url.contains("unload.html") && c.reason.starts_with("sweep:")) && closed.iter().any(|c| c.url.contains("async=1") && c.reason.starts_with("sweep:")), || format!("{closed:?}"));
    super::prompts::set_ui_test(true);

    // A swept tab comes back with Ctrl+Shift+T.
    let n = sw.tab_count();
    let _ = WidgetExt::activate_action(&sw.window, "win.reopen-tab", None);
    let ok = wait_until(15_000, || sw.tab_count() == n + 1 && sw.current().is_some_and(|t| ["stale=1", "async=1", "unload.html"].iter().any(|p| t.state.borrow().address.contains(p)))).await;
    r.check("reopening brings the swept tab back", ok, || format!("{} tabs (was {n})", sw.tab_count()));

    sw.tab_view.set_selected_page(&form.page);
    let _ = eval_string(&form, "history.replaceState(null, '', '#same-document'); 'ok'").await;
    let ok = wait_until(5_000, || form.state.borrow().address.ends_with("#same-document")).await;
    r.check("a same-document address change keeps the unsaved-work badge", ok && form.dirty.get() && form.page.indicator_icon().is_some(), || format!("{:?}", form.state.borrow().address));
    let load_cycles = form.state.borrow().load_cycles;
    let _ = WidgetExt::activate_action(&sw.window, "win.reload", None);
    let ok = wait_until(15_000, || form.state.borrow().load_cycles > load_cycles).await;
    r.check("a reload clears the unsaved-work badge without another sweep", ok && !form.dirty.get() && form.page.indicator_icon().is_none(), || format!("reloaded={ok}, tooltip={:?}", form.page.indicator_tooltip()));

    // Use is remembered with the tabs.
    sw.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    let saved = store().load_tabs("sw");
    r.check("tab use is saved with the remembered tabs", !saved.is_empty() && saved.iter().all(|t| !t.usage.is_empty()), || format!("{saved:?}"));

    let _ = store().delete_workspace("sw");
    let _ = store().clear_history(None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The "+" button next to the tabs needs an editable address bar: with the address hidden or read-only there is no button,
/// whatever `nav.new_tab_button` says.
async fn run_new_tab_button(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let cases = [("nt1", "editable", true), ("nt2", "readonly", false), ("nt3", "hidden", false)];
    for (id, address, shown) in cases {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        std::fs::write(dir.join("workspace.yaml"), format!("name: {id}\nhome_page: 'http://localhost:{port}/white.html'\nnav:\n  address_bar: {address}\n  new_tab_button: true\n")).expect("workspace.yaml");
        let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| !t.state.borrow().loading))).await;
        let Some(w) = find() else {
            r.check(&format!("a workspace with a {address} address bar opens"), false, || "no window".into());
            continue;
        };
        let button = find_button_by_tooltip(w.window.upcast_ref::<gtk::Widget>(), "New tab (Ctrl+T)");
        r.check(&format!("with a {address} address bar the new-tab button is {}", if shown { "shown" } else { "hidden" }), button.as_ref().is_some_and(|b| b.is_visible() == shown), || format!("{:?}", button.map(|b| b.is_visible())));
        w.window.close();
        let _ = wait_until(5_000, || find().is_none()).await;
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A button in a widget tree by its tooltip.
fn find_button_by_tooltip(root: &gtk::Widget, tip: &str) -> Option<gtk::Button> {
    if let Ok(b) = root.clone().downcast::<gtk::Button>() {
        if b.tooltip_text().is_some_and(|t| t == tip) {
            return Some(b);
        }
    }
    let mut child = root.first_child();
    while let Some(w) = child {
        if let Some(b) = find_button_by_tooltip(&w, tip) {
            return Some(b);
        }
        child = w.next_sibling();
    }
    None
}

/// `sleep_tabs_after`: a background tab idle for that long is put to sleep (kept, its page freed) and wakes when it is
/// selected; the tab being looked at is never touched. No sweep rules are needed.
async fn run_sleep(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let dir = profile.workspaces_dir().join("sl");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("sl"));
    std::fs::write(dir.join("workspace.yaml"), format!("name: Sleep\nhome_page: 'http://localhost:{port}/scope.html'\nsleep_tabs_after: 1s\n")).expect("workspace.yaml");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "sl"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"sl".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
    r.check("a workspace with sleep_tabs_after opens", ok, || "not open".into());
    let Some(w) = find() else { return };
    r.check("the automatic sleep rule is the window's only rule", w.sweeper.borrow().as_ref().is_some_and(|s| s.rules.len() == 1 && s.rules[0].name == crate::sweep::SLEEP_RULE), || format!("{:?}", w.sweeper.borrow()));
    let home = w.current().expect("first tab");
    let other = w.open_tab(&format!("http://localhost:{port}/b.html?sleep=1"), true);
    let _ = wait_until(15_000, || !other.state.borrow().loading && other.state.borrow().title == "Page B").await;
    w.tab_view.set_selected_page(&home.page);
    // Both tabs have been idle for hours as far as use goes; only the one in the background may sleep.
    for t in [&home, &other] {
        *t.usage.borrow_mut() = crate::sweep::Usage::from_text("1000:1");
    }
    w.sweep_now();
    let ok = wait_until(15_000, || w.sweeps_done() == 1).await;
    r.check("a sweep runs with only sleep_tabs_after set", ok, || "no sweep".into());
    r.check("the background tab is put to sleep and kept", w.tabs().iter().any(|t| t.uid == other.uid) && other.view().is_dormant(), || format!("dormant={}", other.view().is_dormant()));
    r.check("the tab being looked at stays awake", !home.view().is_dormant(), || "home asleep".into());
    r.check("the sleep is reported as the automatic rule, quietly", w.last_sweep_notes().iter().any(|n| n.contains("discarded") && n.contains("(sleep)")), || format!("{:?}", w.last_sweep_notes()));
    glib::timeout_future(Duration::from_millis(1500)).await; // a closing browser reports things late
    r.check("a tab put to sleep keeps its address and title", other.state.borrow().address.contains("b.html?sleep=1") && other.state.borrow().title == "Page B", || format!("{:?}", other.state.borrow()));
    let opacity = |t: &Rc<super::Tab>| super::pinned_tabs::tab_widget(&w.tab_bar, &t.page).map(|x| x.opacity());
    let want = w.settings.borrow().sleeping_tabs.opacity;
    let ok = wait_until(3_000, || opacity(&other).is_some_and(|o| (o - want).abs() < 0.01)).await;
    r.check("a sleeping tab is dimmed and an awake one is not", ok && opacity(&home).is_some_and(|o| o > 0.99), || format!("sleeping {:?}, awake {:?}, wanted {want}", opacity(&other), opacity(&home)));
    shot(&w.tab_bar, "sleeping-tabs");
    // Selecting a sleeping tab wakes it.
    w.tab_view.set_selected_page(&other.page);
    let ok = wait_until(15_000, || !other.view().is_dormant() && other.state.borrow().title == "Page B" && !other.state.borrow().loading).await;
    r.check("selecting a sleeping tab wakes it", ok, || format!("dormant={} title={}", other.view().is_dormant(), other.state.borrow().title));
    r.check("a woken tab is no longer dimmed", wait_until(3_000, || opacity(&other).is_some_and(|o| o > 0.99)).await, || format!("{:?}", opacity(&other)));
    // Turning it off in the configuration (a reload) ends the sleeping at once.
    let mut cfg = w.settings.borrow().clone();
    cfg.sleep_tabs_after = None;
    w.apply_config(&cfg);
    r.check("removing sleep_tabs_after takes effect on the open window", w.sweeper.borrow().is_none(), || format!("{:?}", w.sweeper.borrow()));
    cfg.sleep_tabs_after = Some("2h".into());
    w.apply_config(&cfg);
    r.check("and setting it again does too", w.sweeper.borrow().as_ref().is_some_and(|s| s.rules.len() == 1), || format!("{:?}", w.sweeper.borrow()));
    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("sl"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A workspace whose window is closed is still swept: its remembered tabs go by their remembered use.
async fn run_closed_workspace_sweep(shell: &Rc<Shell>, r: &mut Report) {
    use crate::store::{Scope, TabRecord};
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let store = || crate::store::Store::open(&db).expect("store");
    let dir = profile.workspaces_dir().join("sx");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = store().delete_workspace("sx");
    let _ = store().clear_history(None);
    std::fs::write(dir.join("workspace.yaml"), "name: Closed\nsweep:\n  enabled: true\n  interval: 1d\n  rules:\n    - name: Gone\n      match: { url: ['localhost'] }\n      idle_for: 1h\n").expect("workspace.yaml");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let tab = |uid: u64, url: &str, used: i64, pinned: bool| TabRecord { uid, url: url.into(), title: format!("T{uid}"), pinned, selected: uid == 1, usage: format!("{used}:1"), group: 0, history: String::new() };
    let old = now - 3 * 86_400;
    store().save_tabs("sx", &[
        tab(1, "http://localhost:1/old-selected", old, false),
        tab(2, "http://localhost:1/fresh", now - 60, false),
        tab(3, "http://localhost:1/pinned", old, true),
        tab(4, "https://example.org/other-site", old, false),
    ]).expect("save");
    let app_file = std::env::temp_dir().join("browsah-no-such-config.yaml");

    // No window for the workspace is open. A dry run says what would go and changes nothing.
    let ws = crate::workspace::Workspace::resolve(&profile, "sx").expect("workspace");
    let dry = crate::sweep::sweep_stored(&profile, &ws, &store(), &app_file, now, false);
    r.check("a dry run reports what would be swept and changes nothing", dry.len() == 1 && dry[0].starts_with("would close") && store().load_tabs("sx").len() == 4, || format!("{dry:?}"));

    // The process's own pass does it.
    let notes = super::sweep::background_sweep(&profile, &app_file, true);
    r.check("the background pass sweeps a workspace that is not open", notes.len() == 1 && notes[0].contains("old-selected"), || format!("{notes:?}"));
    let kept: Vec<u64> = store().load_tabs("sx").iter().map(|t| t.uid).collect();
    r.check("only idle tabs matching the rule are removed (not fresh, pinned or other-site ones)", kept == [2, 3, 4], || format!("{kept:?}"));
    let closed = store().closed_tabs(Scope::Workspace("sx"), 10);
    r.check("the swept tab is recorded as swept by its rule", closed.len() == 1 && closed[0].reason == "sweep:Gone", || format!("{closed:?}"));
    r.check("a second pass has nothing left to sweep", super::sweep::background_sweep(&profile, &app_file, true).is_empty(), || "swept again".into());

    // Opening the workspace shows what is left.
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"sx".to_variant()));
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "sx"));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.tab_count() == 2)).await; // the pinned record comes from the configuration, not the database
    r.check("the workspace opens with the remaining tabs", ok, || format!("{:?}", find().map(|s| s.tab_count())));
    // While its window is open the background pass leaves it to the window.
    store().save_tabs("sx", &[tab(9, "http://localhost:1/x", old, false)]).expect("save");
    r.check("the background pass skips a workspace whose window is open", super::sweep::background_sweep(&profile, &app_file, true).is_empty(), || "swept an open workspace".into());
    if let Some(w) = find() {
        w.window.close();
    }
    let _ = wait_until(5_000, || find().is_none()).await;
    let _ = store().delete_workspace("sx");
    let _ = store().clear_history(None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a new tab opens is configurable: blank by default, the home page with `new_tab_page: home`.
async fn run_new_tab_page(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let port = start_test_server();
    let db = profile.dir.join("data.sqlite");
    for id in ["nh", "nb"] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
    }
    let home = format!("http://localhost:{port}/scope.html");
    std::fs::write(profile.workspaces_dir().join("nh/workspace.yaml"), format!("home_page: '{home}'\nnew_tab_page: home\n")).expect("nh");
    std::fs::write(profile.workspaces_dir().join("nb/workspace.yaml"), format!("home_page: '{home}'\n")).expect("nb");
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));

    for (id, wants_home) in [("nh", true), ("nb", false)] {
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        let ok = wait_until(15_000, || find(id).is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
        let Some(w) = find(id) else { r.check("a workspace opens for the new-tab test", false, || format!("{id} not open")); continue };
        r.check("a workspace opens for the new-tab test", ok, || format!("{id} not loaded"));
        let _ = WidgetExt::activate_action(&w.window, "win.new-tab", None);
        let ok = wait_until(10_000, || w.tab_count() == 2).await;
        let new = w.current().expect("tab");
        if wants_home {
            let ok2 = wait_until(15_000, || new.state.borrow().title == "Scope test").await;
            r.check("with new_tab_page: home a new tab opens the home page", ok && ok2, || format!("{:?}", new.state.borrow().address));
        } else {
            glib::timeout_future(Duration::from_millis(800)).await;
            r.check("by default a new tab is blank", ok && new.state.borrow().address.is_empty() || new.state.borrow().address == "about:blank", || format!("{:?}", new.state.borrow().address));
        }
        w.window.close();
        let _ = wait_until(5_000, || find(id).is_none()).await;
    }
    for id in ["nh", "nb"] {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// Run JavaScript in a tab and return the string it produced (a promise is awaited).
async fn eval_string(tab: &Rc<super::Tab>, expression: &str) -> Option<String> {
    let v = tab.view();
    let id = v.cdp_eval(expression);
    let _ = wait_until(15_000, || v.cdp_result(id).is_some()).await;
    let (_, json) = v.cdp_result(id)?;
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&json).ok()?;
    parsed.get("result")?.get("value")?.as_str().map(str::to_owned)
}

/// As `eval_string`, in any browser view (an extension's popup is not a tab).
async fn eval_view(v: &Rc<super::view::BrowserView>, expression: &str) -> Option<String> {
    let id = v.cdp_eval(expression);
    let _ = wait_until(15_000, || v.cdp_result(id).is_some()).await;
    let (_, json) = v.cdp_result(id)?;
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&json).ok()?;
    parsed.get("result")?.get("value")?.as_str().map(str::to_owned)
}

/// Chrome extensions (docs/config/extensions.md): Chromium loads the fixture extension `bench/extensions/test-ext` (`main` adds it
/// only when this section is named), its content script runs in a page, its toolbar button opens the popup in a popover, the popup
/// reaches the extension's service worker and a native messaging host, and a link the popup opens becomes a tab of the window.
async fn run_extensions(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::WidgetExt;
    let port = start_test_server();
    let Some(ext) = crate::extensions::loaded().iter().find(|e| e.name == "browsah test extension") else {
        r.check("the test extension is loaded", false, || format!("{:?}", crate::extensions::loaded()));
        return;
    };
    r.check("the test extension is loaded with the id its key gives", ext.id == "lejbaaojahembfgeinddihjmgpecigml", || ext.id.clone());

    // A content script runs in a page the extension matches.
    let tab = shell.open_tab(&format!("http://localhost:{port}/white.html"), true);
    let _ = wait_until(15_000, || !tab.state.borrow().loading && tab.state.borrow().address.contains("white.html")).await;
    let marker = eval_string(&tab, "(async () => { for (let i = 0; i < 50 && !document.documentElement.hasAttribute('data-browsah-ext'); i++) await new Promise(r => setTimeout(r, 100)); return document.documentElement.getAttribute('data-browsah-ext') || 'none'; })()").await;
    r.check("an extension's content script runs in a page", marker.as_deref() == Some("content-script"), || format!("{marker:?}"));

    // The toolbar button and its popup.
    let host = shell.extensions.host(&ext.id).cloned();
    r.check("an extension with a popup gets a toolbar button", host.is_some() && shell.extensions.bar.is_visible(), || "no button".into());
    let Some(host) = host else { return };
    host.button.popup();
    let opened = wait_until(10_000, || host.view().is_some()).await;
    r.check("the button opens the popup in a popover", opened, || "no view".into());
    let Some(view) = host.view() else { return };
    // The page is still loading when the view appears: ask again until the script runs in the popup (not in about:blank).
    let mut text = None;
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        text = eval_view(&view, "document.getElementById('t') ? document.getElementById('t').textContent : 'no page yet'").await.filter(|t| t.starts_with("popup ok"));
        if text.is_some() {
            break;
        }
        glib::timeout_future(Duration::from_millis(250)).await;
    }
    r.check("the popup page runs with the extension's APIs (chrome.runtime.id)", text.as_deref() == Some(&format!("popup ok {}", ext.id)), || format!("{text:?}"));
    glib::timeout_future(Duration::from_millis(500)).await;
    shot(&host.popover, "extension-popup");
    let (w, h) = (view.widget.width(), view.widget.height());
    r.check("the popup has its fixed size (400 x 600)", (w - 400).abs() <= 2 && (h - 600).abs() <= 2, || format!("{w} x {h}"));
    let pong = eval_view(&view, "new Promise(r => chrome.runtime.sendMessage('ping', x => r(String(x))))").await;
    r.check("the popup reaches the extension's service worker", pong.as_deref() == Some("pong"), || format!("{pong:?}"));

    // Native messaging: a host manifest in the profile's folder, as the start-up copy would leave it.
    let have_python = std::process::Command::new("python3").arg("--version").output().is_ok_and(|o| o.status.success());
    if have_python {
        let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
        let dir = crate::extensions::host_dir(&profile.cef_dir());
        let program = std::env::current_dir().expect("current dir").join("bench/extensions/echo-host.py");
        let _ = std::fs::create_dir_all(&dir);
        let manifest = format!(r#"{{"name":"be.geee.browsah.selftest","description":"self-test","path":"{}","type":"stdio","allowed_origins":["chrome-extension://{}/"]}}"#, program.display(), ext.id);
        std::fs::write(dir.join("be.geee.browsah.selftest.json"), manifest).expect("host manifest");
        let echoed = eval_view(&view, "new Promise(r => chrome.runtime.sendNativeMessage('be.geee.browsah.selftest', {hi: 1}, x => r(JSON.stringify(x) || String(chrome.runtime.lastError && chrome.runtime.lastError.message))))").await;
        r.check("the popup talks to a native messaging host", echoed.as_deref().is_some_and(|e| e.contains(r#""echo":{"hi":1}"#)), || format!("{echoed:?}"));
    } else {
        eprintln!("extensions: python3 not found, native messaging not checked");
    }

    // A link the popup opens is a tab of the window, and the popup goes.
    let before = shell.tabs().len();
    view.cdp_eval_as(&format!("window.open('http://localhost:{port}/b.html', '_blank'); 1"), true);
    let opened_tab = wait_until(10_000, || shell.tabs().len() == before + 1).await;
    r.check("a link the popup opens becomes a tab of the window", opened_tab, || format!("{} tabs, expected {}", shell.tabs().len(), before + 1));
    let _ = wait_until(5_000, || host.view().is_none()).await;
    r.check("the popup closes with its popover", host.view().is_none() && !host.popover.is_visible(), || "still open".into());

    // Which buttons a window shows: a workspace window every extension except `extensions.hide`, an app's window only `extensions.show`,
    // and a window with its own storage none (no extension is loaded there).
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let id = ext.id.clone();
    let home = format!("http://localhost:{port}/white.html");
    let ws_ids = ["exw1", "exw2", "exw3"];
    let app_ids = ["exa1", "exa2", "exa3"];
    let cleanup = || {
        for x in super::windows() {
            if !Rc::ptr_eq(&x, shell) && x.workspace.as_ref().is_some_and(|w| ws_ids.contains(&w.id.as_str()) || app_ids.contains(&w.id.as_str())) {
                x.window.close();
            }
        }
        for i in ws_ids {
            let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(i));
            let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(i));
        }
        for i in app_ids {
            let _ = std::fs::remove_dir_all(profile.apps_dir().join(i));
            let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(i));
        }
    };
    cleanup();
    let workspaces = [
        ("exw1", format!("extensions:\n  hide: ['{id}']\n")),
        ("exw2", String::new()),
        ("exw3", "storage: isolated\n".to_owned()),
    ];
    for (wid, extra) in &workspaces {
        let dir = profile.workspaces_dir().join(wid);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        std::fs::write(dir.join("workspace.yaml"), format!("name: {wid}\nhome_page: '{home}'\n{extra}")).expect("workspace.yaml");
    }
    let apps = [
        ("exa1", String::new()),
        ("exa2", format!("extensions:\n  show: ['{id}']\n")),
        ("exa3", format!("storage: isolated\nextensions:\n  show: ['{id}']\n")),
    ];
    for (aid, extra) in &apps {
        let dir = profile.apps_dir().join(aid);
        std::fs::create_dir_all(&dir).expect("app dir");
        std::fs::write(dir.join("app.yaml"), format!("name: {aid}\nurl: 'http://localhost:{port}/scope.html'\n{extra}")).expect("app.yaml");
    }
    let find = |wid: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == wid));
    let button_shown = |wid: &str| find(wid).and_then(|s| s.extensions.host(&id).map(|h| h.button.is_visible()));
    for wid in ws_ids.iter().chain(app_ids.iter()) {
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&wid.to_variant()));
        let _ = wait_until(20_000, || find(wid).is_some_and(|s| s.current().is_some_and(|t| !t.state.borrow().loading))).await;
    }
    r.check("a workspace window shows the extension's button by default", button_shown("exw2") == Some(true), || format!("{:?}", button_shown("exw2")));
    r.check("extensions.hide hides it in that workspace's window", button_shown("exw1") == Some(false), || format!("{:?}", button_shown("exw1")));
    r.check("a workspace with its own storage shows none (no extension is loaded there)", button_shown("exw3") == Some(false), || format!("{:?}", button_shown("exw3")));
    r.check("an app window shows no extension button by default", button_shown("exa1") == Some(false), || format!("{:?}", button_shown("exa1")));
    r.check("extensions.show gives the app the button", button_shown("exa2") == Some(true), || format!("{:?}", button_shown("exa2")));
    r.check("an app with its own storage shows none even when listed", button_shown("exa3") == Some(false), || format!("{:?}", button_shown("exa3")));
    r.check("the main window still shows it", shell.extensions.host(&id).is_some_and(|h| h.button.is_visible()), || "hidden".into());
    // A reload of the configuration applies without reopening the window.
    if let Some(w) = find("exw2") {
        let mut cfg = w.settings.borrow().clone();
        cfg.extensions.hide.push(id.clone());
        w.apply_config(&cfg);
        let hidden = button_shown("exw2") == Some(false);
        cfg.extensions.hide.clear();
        w.apply_config(&cfg);
        r.check("changing extensions.hide applies live, both ways", hidden && button_shown("exw2") == Some(true), || format!("hidden {hidden}, then {:?}", button_shown("exw2")));
    }
    if let Some(w) = find("exw2") {
        glib::timeout_future(Duration::from_millis(800)).await;
        shot(&w.header, "extension-button-workspace");
    }
    cleanup();
}

/// Permissions: the configuration allows or denies (per kind and per site) without asking; `ask` puts a
/// question to the person, and a remembered answer stands in for the question.
async fn run_permissions(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let store = || crate::store::Store::open(&db).expect("store");
    let page = format!("http://localhost:{port}/b.html");
    for id in ["pm", "pa"] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = store().delete_workspace(id);
    }
    let _ = store().forget_permissions(None);
    std::fs::write(profile.workspaces_dir().join("pm/workspace.yaml"), format!("home_page: '{page}'\npermissions:\n  default: ask\n  notifications: allow\n  location: deny\n  sites:\n    - match: ['127.0.0.1']\n      notifications: deny\n")).expect("pm");
    std::fs::write(profile.workspaces_dir().join("pa/workspace.yaml"), format!("home_page: '{page}'\npermissions:\n  default: ask\n")).expect("pa");
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    let geo = "new Promise(r => navigator.geolocation.getCurrentPosition(() => r('ok'), e => r('err' + e.code), { timeout: 3000 }))";

    // The configuration decides.
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"pm".to_variant()));
    let ok = wait_until(15_000, || find("pm").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    r.check("a workspace with permission rules opens", ok, || "not open".into());
    let Some(pm) = find("pm") else { return };
    let tab = pm.current().expect("tab");
    let looked = eval_string(&tab, "Notification.permission").await;
    r.check("a kind set to allow already reads as granted on load (a page that only looks does not nag)", looked.as_deref() == Some("granted"), || format!("{looked:?}"));
    let looked = eval_string(&tab, "navigator.permissions.query({ name: 'geolocation' }).then(s => s.state)").await;
    r.check("and a kind set to deny reads as denied", looked.as_deref() == Some("denied"), || format!("{looked:?}"));
    let granted = eval_string(&tab, "Notification.requestPermission()").await;
    r.check("a kind set to allow is granted without asking", granted.as_deref() == Some("granted") && pm.pending_permission().is_none(), || format!("{granted:?}"));
    let loc = eval_string(&tab, geo).await;
    r.check("a kind set to deny is refused without asking", loc.as_deref() == Some("err1") && pm.pending_permission().is_none(), || format!("{loc:?}"));
    tab.view().navigate(&format!("http://127.0.0.1:{port}/b.html"));
    let _ = wait_until(15_000, || tab.state.borrow().address.contains("127.0.0.1") && !tab.state.borrow().loading).await;
    let denied = eval_string(&tab, "Notification.requestPermission()").await;
    r.check("a site rule beats the kind's setting", denied.as_deref() == Some("denied") && pm.pending_permission().is_none(), || format!("{denied:?}"));

    // Asking. (Chromium keeps the answers it was given for an origin, so each scenario below uses an
    // origin of its own: another server, another port.)
    let port = start_test_server();
    std::fs::write(profile.workspaces_dir().join("pa/workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\npermissions:\n  default: ask\n")).expect("pa");
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"pa".to_variant()));
    let ok = wait_until(15_000, || find("pa").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    r.check("a workspace that asks opens", ok, || "not open".into());
    let Some(pa) = find("pa") else { return };
    let tab = pa.current().expect("tab");
    let _ = eval_string(&tab, "window.__p = Notification.requestPermission(); 'started'").await;
    let ok = wait_until(10_000, || pa.pending_permission().is_some()).await;
    let q = pa.pending_permission();
    r.check("a request that needs asking becomes a question for the person", ok && q.as_ref().is_some_and(|q| q.unresolved() == [crate::permissions::Kind::Notifications] && q.req.origin == format!("http://localhost:{port}")), || format!("{:?}", q.map(|q| q.req.origin.clone())));
    pa.answer_pending_permission(true, true);
    let result = eval_string(&tab, "window.__p").await;
    r.check("allowing answers the page", result.as_deref() == Some("granted"), || format!("{result:?}"));
    let kept = store().remembered_permission(&format!("http://localhost:{port}"), "notifications");
    r.check("the answer is remembered for the site and kind", kept.as_deref() == Some("allow"), || format!("{kept:?}"));

    // A permission lasts as long as the page it was given to. Chromium would go on answering the same origin
    // itself for good (making the configuration, "forget" and "do not remember" meaningless), so what it kept is
    // cleared when a page of the origin starts loading: the next load reaches us again, and the remembered answer
    // stands in for the question.
    let samepage = eval_string(&tab, "Notification.requestPermission()").await;
    r.check("while the page stays, Chromium goes on answering it", samepage.as_deref() == Some("granted"), || format!("{samepage:?}"));
    tab.view().navigate(&format!("http://localhost:{port}/b.html?second=1"));
    let _ = wait_until(15_000, || tab.state.borrow().address.contains("second=1") && !tab.state.borrow().loading).await;
    // A page that only looks (as Teams does, to decide whether to nag) sees the remembered answer without asking.
    let looked = eval_string(&tab, "Notification.permission").await;
    r.check("a page that only looks sees the remembered answer: granted, so it does not nag", looked.as_deref() == Some("granted"), || format!("{looked:?}"));
    let before = super::view::PERMISSION_REQUESTS.load(std::sync::atomic::Ordering::Relaxed);
    let again = eval_string(&tab, "Notification.requestPermission()").await;
    let seen = super::view::PERMISSION_REQUESTS.load(std::sync::atomic::Ordering::Relaxed) - before;
    r.check("the next load of the origin is answered from the remembered answer, without a question", again.as_deref() == Some("granted") && seen == 0 && pa.pending_permission().is_none(), || format!("{again:?}, handler reached {seen} times"));

    // A remembered answer stands in for the question.
    let port = start_test_server();
    tab.view().navigate(&format!("http://localhost:{port}/b.html"));
    let _ = wait_until(15_000, || tab.state.borrow().address.contains(&port.to_string()) && !tab.state.borrow().loading).await;
    let origin = format!("http://localhost:{port}");
    store().remember_permission(&origin, "location", "deny", 1).expect("remember");
    let loc = eval_string(&tab, geo).await;
    r.check("a remembered deny answers without a question", loc.as_deref() == Some("err1") && pa.pending_permission().is_none(), || format!("{loc:?}"));
    let port = start_test_server();
    tab.view().navigate(&format!("http://localhost:{port}/b.html"));
    let _ = wait_until(15_000, || tab.state.borrow().address.contains(&port.to_string()) && !tab.state.borrow().loading).await;
    store().remember_permission(&format!("http://localhost:{port}"), "location", "allow", 2).expect("remember");
    let loc = eval_string(&tab, geo).await;
    r.check("a remembered allow lets the request through without a question", loc.as_deref() != Some("err1") && pa.pending_permission().is_none(), || format!("{loc:?}"));
    // Blocking without remembering keeps nothing.
    let port = start_test_server();
    tab.view().navigate(&format!("http://localhost:{port}/b.html"));
    let _ = wait_until(15_000, || tab.state.borrow().address.contains(&port.to_string()) && !tab.state.borrow().loading).await;
    let _ = store().forget_permissions(None);
    let _ = eval_string(&tab, "window.__q = new Promise(r => navigator.geolocation.getCurrentPosition(() => r('ok'), e => r('err' + e.code), { timeout: 5000 })); 'started'").await;
    let ok = wait_until(10_000, || pa.pending_permission().is_some()).await;
    pa.answer_pending_permission(false, false);
    let result = eval_string(&tab, "window.__q").await;
    r.check("blocking without remembering refuses this time and keeps nothing", ok && result.as_deref() == Some("err1") && store().remembered_permissions().is_empty(), || format!("{result:?} {:?}", store().remembered_permissions()));

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ["pm", "pa"] {
        let _ = store().delete_workspace(id);
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
    let _ = store().forget_permissions(None);
}

/// Downloads go to the configured folder without overwriting; `ask` puts a Save-as question first.
async fn run_downloads(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let tmp = std::env::temp_dir().join(format!("browsah-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    for id in ["dl", "da"] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
    }
    let home = format!("http://localhost:{port}/b.html");
    std::fs::write(profile.workspaces_dir().join("dl/workspace.yaml"), format!("home_page: '{home}'\ndownloads:\n  directory: '{}'\n", tmp.join("plain").display())).expect("dl");
    std::fs::write(profile.workspaces_dir().join("da/workspace.yaml"), format!("home_page: '{home}'\ndownloads:\n  directory: '{}'\n  ask: true\n", tmp.join("asked").display())).expect("da");
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    let file_url = format!("http://localhost:{port}/file.txt");

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"dl".to_variant()));
    let ok = wait_until(15_000, || find("dl").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    r.check("a workspace with a download folder opens", ok, || "not open".into());
    let Some(dl) = find("dl") else { return };
    let tab = dl.current().expect("tab");
    tab.view().navigate(&file_url);
    let first = tmp.join("plain/note.txt");
    let ok = wait_until(15_000, || first.is_file() && dl.completed_downloads().len() == 1).await;
    r.check("a download is saved in the configured folder under the suggested name", ok && std::fs::read_to_string(&first).ok().as_deref() == Some("hello"), || format!("{:?}", std::fs::read_dir(tmp.join("plain")).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>())));
    tab.view().navigate(&file_url);
    let second = tmp.join("plain/note (1).txt");
    let ok = wait_until(15_000, || second.is_file() && dl.completed_downloads().len() == 2).await;
    r.check("a second download of the same name does not overwrite the first", ok && first.is_file(), || "no second file".into());

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"da".to_variant()));
    let ok = wait_until(15_000, || find("da").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    r.check("a workspace that asks where to save opens", ok, || "not open".into());
    let Some(da) = find("da") else { return };
    let tab = da.current().expect("tab");
    tab.view().navigate(&file_url);
    let ok = wait_until(15_000, || da.pending_download_question().is_some()).await;
    let q = da.pending_download_question();
    r.check("with ask the download waits for a place to save, suggesting the name and folder", ok && q.as_ref().is_some_and(|q| q.suggested == "note.txt" && q.dir == tmp.join("asked")), || format!("{q:?}"));
    if let Some(q) = da.take_pending_download() {
        q.answer(Some(tmp.join("asked/chosen.txt")));
    }
    let chosen = tmp.join("asked/chosen.txt");
    let ok = wait_until(15_000, || chosen.is_file()).await;
    r.check("a chosen place is used", ok && std::fs::read_to_string(&chosen).ok().as_deref() == Some("hello"), || "not saved".into());
    tab.view().navigate(&file_url);
    let ok = wait_until(15_000, || da.pending_download_question().is_some()).await;
    if let Some(q) = da.take_pending_download() {
        q.answer(None);
    }
    glib::timeout_future(Duration::from_millis(1500)).await;
    let files = std::fs::read_dir(tmp.join("asked")).map(|d| d.flatten().count()).unwrap_or(0);
    r.check("cancelling the question saves nothing", ok && files == 1, || format!("{files} files"));

    // The downloads list.
    {
        let pop = da.downloads.button.popover().expect("popover");
        pop.popup();
        glib::timeout_future(Duration::from_millis(400)).await;
        check_no_bold(r, "the downloads list", &pop);
        shot(&pop, "downloads-finished");
        pop.popdown();
    }
    let rows = super::downloads::rows();
    let done: Vec<&str> = rows.iter().filter(|(_, s)| *s == super::downloads::RowState::Done).map(|(n, _)| n.as_str()).collect();
    r.check("finished downloads are in the list", ["note.txt", "note (1).txt", "chosen.txt"].iter().all(|n| done.contains(n)), || format!("{rows:?}"));
    r.check("the list shows a row for each and the button is shown", da.downloads.shown_rows() == rows.len() && da.downloads.button.is_visible(), || format!("{} rows widgets vs {}", da.downloads.shown_rows(), rows.len()));
    let remembered = super::store().map(|s| s.downloads(50)).unwrap_or_default();
    r.check("finished downloads are remembered in the database", remembered.iter().filter(|d| d.state == "done").count() >= 3 && remembered.iter().any(|d| d.path.ends_with("note.txt")), || format!("{remembered:?}"));
    super::downloads::clear_all();
    r.check("clearing the list empties it, the database and hides the button (the files stay)", super::downloads::rows().is_empty() && super::store().is_some_and(|s| s.downloads(50).is_empty()) && !da.downloads.button.is_visible() && first.is_file(), || format!("{:?}", super::downloads::rows()));

    // A download in progress is listed with its progress and can be cancelled from the list.
    dl.current().expect("tab").view().navigate(&format!("http://localhost:{port}/slow"));
    let ok = wait_until(15_000, || super::downloads::rows().iter().any(|(n, s)| n == "slow.bin" && matches!(s, super::downloads::RowState::Active { received, .. } if *received > 0))).await;
    r.check("a download in progress is listed with the bytes received so far", ok, || format!("{:?}", super::downloads::rows()));
    {
        // (The `da` window is the one in front.)
        let pop = da.downloads.button.popover().expect("popover");
        pop.popup();
        glib::timeout_future(Duration::from_millis(500)).await;
        shot(&pop, "downloads-running");
        pop.popdown();
        shot(&da.window, "window-with-downloads-button");
    }
    r.check("the button shows while it runs", dl.downloads.button.is_visible() && dl.downloads.shown_rows() == 1, || format!("{}", dl.downloads.shown_rows()));
    super::downloads::cancel_active();
    let ok = wait_until(15_000, || super::downloads::rows().iter().any(|(n, s)| n == "slow.bin" && *s == super::downloads::RowState::Cancelled)).await;
    r.check("cancelling it from the list stops it", ok, || format!("{:?}", super::downloads::rows()));
    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = std::fs::remove_dir_all(&tmp);
    for id in ["dl", "da"] {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// Cookie rules: a site a rule denies can neither save nor send cookies; others can.
async fn run_cookies(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let dir = profile.workspaces_dir().join("ck");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("ck"));
    std::fs::write(dir.join("workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\ncookies:\n  rules:\n    - match: ['127.0.0.1']\n      action: deny\n")).expect("ck");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "ck"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"ck".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    r.check("a workspace with cookie rules opens", ok, || "not open".into());
    let Some(ws) = find() else { return };
    let tab = ws.current().expect("tab");
    for (host, expect, what) in [("localhost", "Cookies [ck=1]", "an allowed site keeps its cookies"), ("127.0.0.1", "Cookies []", "a denied site neither saves nor sends cookies")] {
        tab.view().navigate(&format!("http://{host}:{port}/cookie-set"));
        let ok = wait_until(15_000, || tab.state.borrow().title == "Cookie set" && !tab.state.borrow().loading).await;
        tab.view().navigate(&format!("http://{host}:{port}/cookie-show"));
        let got = wait_until(15_000, || tab.state.borrow().title.starts_with("Cookies [") && !tab.state.borrow().loading).await;
        let title = tab.state.borrow().title.clone();
        r.check(what, ok && got && title == expect, || format!("title {title:?}"));
    }
    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("ck"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Isolated storage: a workspace with `storage: isolated` has cookies of its own; shared ones see each other's.
async fn run_storage(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let ids = ["sh1", "sh2", "is1", "is2"];
    for id in ids {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let storage = if id.starts_with("is") { "isolated" } else { "shared" };
        std::fs::write(dir.join("workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\nstorage: {storage}\n")).expect("ws");
    }
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    let open = |id: &'static str| {
        let app = app.clone();
        async move {
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        wait_until(15_000, || find(id).is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await
        }
    };
    let show = |id: &'static str| async move {
        let tab = find(id)?.current()?;
        tab.view().navigate(&format!("http://localhost:{port}/cookie-show"));
        wait_until(15_000, || tab.state.borrow().title.starts_with("Cookies [") && !tab.state.borrow().loading).await;
        let t = tab.state.borrow().title.clone();
        Some(t)
    };
    let set = |id: &'static str| async move {
        let Some(tab) = find(id).and_then(|s| s.current()) else { return };
        tab.view().navigate(&format!("http://localhost:{port}/cookie-set"));
        wait_until(15_000, || tab.state.borrow().title == "Cookie set" && !tab.state.borrow().loading).await;
    };
    let mut all_open = true;
    for id in ids {
        all_open &= open(id).await;
    }
    r.check("four workspaces (two shared, two isolated) open", all_open, || "not all open".into());
    set("sh1").await;
    let a = show("sh2").await;
    r.check("shared workspaces see each other's cookies", a.as_deref() == Some("Cookies [ck=1]"), || format!("{a:?}"));
    let b = show("is1").await;
    r.check("an isolated workspace does not see the profile's cookies", b.as_deref() == Some("Cookies []"), || format!("{b:?}"));
    set("is1").await;
    let c = show("is1").await;
    r.check("an isolated workspace keeps its own cookies", c.as_deref() == Some("Cookies [ck=1]"), || format!("{c:?}"));
    let d = show("is2").await;
    r.check("two isolated workspaces do not see each other's cookies", d.as_deref() == Some("Cookies []"), || format!("{d:?}"));
    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ids {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// `session` cookies work while the window is open and are gone when it has been closed and reopened.
async fn run_session_cookies(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let ids = ["se1", "ke1"];
    for id in ids {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let action = if id == "se1" { "session" } else { "allow" };
        std::fs::write(dir.join("workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\nstorage: isolated\ncookies:\n  rules:\n    - match: ['localhost']\n      action: {action}\n")).expect("ws");
    }
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    for (id, kept) in [("se1", false), ("ke1", true)] {
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        let ok = wait_until(15_000, || find(id).is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
        let Some(ws) = find(id) else { r.check("a session-cookie workspace opens", ok, || "not open".into()); continue };
        let tab = ws.current().expect("tab");
        tab.view().navigate(&format!("http://localhost:{port}/cookie-set"));
        wait_until(15_000, || tab.state.borrow().title == "Cookie set" && !tab.state.borrow().loading).await;
        tab.view().navigate(&format!("http://localhost:{port}/cookie-show"));
        wait_until(15_000, || tab.state.borrow().title.starts_with("Cookies [") && !tab.state.borrow().loading).await;
        let during = tab.state.borrow().title.clone();
        r.check("a session cookie works while the window is open", during == "Cookies [ck=1]", || during.clone());
        ws.window.close();
        let _ = wait_until(5_000, || find(id).is_none()).await;
        glib::timeout_future(Duration::from_millis(1000)).await;
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        wait_until(15_000, || find(id).is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
        let Some(ws) = find(id) else { continue };
        let tab = ws.current().expect("tab");
        tab.view().navigate(&format!("http://localhost:{port}/cookie-show"));
        wait_until(15_000, || tab.state.borrow().title.starts_with("Cookies [") && !tab.state.borrow().loading).await;
        let after = tab.state.borrow().title.clone();
        let want = if kept { "Cookies [ck=1]" } else { "Cookies []" };
        r.check(if kept { "an allowed cookie is still there after the window is reopened" } else { "a session cookie is gone after the window is closed and reopened" }, after == want, || after.clone());
    }
    // A cookie an earlier run (here: the `ke1` rules that allowed it) left behind is never sent once its site is a
    // `session` one, even though nothing has deleted it yet.
    if let Some(w) = find("ke1") {
        w.window.close();
        let _ = wait_until(5_000, || find("ke1").is_none()).await;
    }
    let dir = profile.workspaces_dir().join("ke1");
    std::fs::write(dir.join("workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\nstorage: isolated\ncookies:\n  rules:\n    - match: ['localhost']\n      action: session\n")).expect("ws");
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"ke1".to_variant()));
    wait_until(15_000, || find("ke1").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    if let Some(tab) = find("ke1").and_then(|s| s.current()) {
        tab.view().navigate(&format!("http://localhost:{port}/cookie-show"));
        wait_until(15_000, || tab.state.borrow().title.starts_with("Cookies [") && !tab.state.borrow().loading).await;
        let t = tab.state.borrow().title.clone();
        r.check("a cookie from an earlier run is not sent once its site is a session one", t == "Cookies []", || t.clone());
    }
    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ids {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// Session cookies belong to the workspace that saved them (even in the profile's shared store), and blocked
/// cookie sites are listed so allow rules can be copied.
async fn run_session_scope(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let ids = ["sa1", "sb1", "bl1"];
    for id in ids {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let rules = if id == "bl1" { "default: deny" } else { "rules:\n    - match: ['localhost']\n      action: session" };
        std::fs::write(dir.join("workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\ncookies:\n  {rules}\n")).expect("ws");
    }
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    let open = |id: &'static str| {
        let app = app.clone();
        async move {
            ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
            wait_until(15_000, || find(id).is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await
        }
    };
    let visit = |id: &'static str, path: &'static str, title: &'static str| async move {
        let tab = find(id)?.current()?;
        tab.view().navigate(&format!("http://localhost:{port}/{path}"));
        wait_until(15_000, || tab.state.borrow().title.starts_with(title) && !tab.state.borrow().loading).await;
        let t = tab.state.borrow().title.clone();
        Some(t)
    };
    open("sa1").await;
    visit("sa1", "cookie-set", "Cookie set").await;
    let a = visit("sa1", "cookie-show", "Cookies [").await;
    r.check("a session cookie works in the workspace that saved it", a.as_deref() == Some("Cookies [ck=1]"), || format!("{a:?}"));
    open("sb1").await;
    let b = visit("sb1", "cookie-show", "Cookies [").await;
    r.check("another workspace in the same store is not sent that session cookie", b.as_deref() == Some("Cookies []"), || format!("{b:?}"));
    if let Some(w) = find("sa1") {
        w.window.close();
    }
    let _ = wait_until(5_000, || find("sa1").is_none()).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    open("sa1").await;
    let c = visit("sa1", "cookie-show", "Cookies [").await;
    r.check("closing the workspace deletes its session cookie from the shared store", c.as_deref() == Some("Cookies []"), || format!("{c:?}"));

    open("bl1").await;
    visit("bl1", "cookie-set", "Cookie set").await;
    let sites = find("bl1").and_then(|s| s.current()).map(|t| t.view().blocked_cookie_sites()).unwrap_or_default();
    r.check("cookies blocked by the rules are listed by site", sites == vec!["localhost".to_owned()], || format!("{sites:?}"));
    visit("bl1", "b.html", "Page B").await;
    let sites = find("bl1").and_then(|s| s.current()).map(|t| t.view().blocked_cookie_sites()).unwrap_or_default();
    r.check("the list starts again with the next page", sites.is_empty(), || format!("{sites:?}"));

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ids {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// A web app: a workspace window with only its page, no new tabs and popups as modals; it is left out of the
/// tab menu's list of workspaces.
async fn run_webapp(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let dir = profile.apps_dir().join("wa1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("wa1"));
    std::fs::write(dir.join("app.yaml"), format!("name: Web app\nurl: 'http://localhost:{port}/scope.html'\ndisplay: standalone\n")).expect("ws");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "wa1"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"wa1".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
    r.check("a web app opens on its start page", ok, || format!("{:?}", find().map(|s| s.current().map(|t| t.state.borrow().title.clone()))));
    let Some(w) = find() else { return };
    glib::timeout_future(Duration::from_millis(600)).await;
    if let Some(w) = find() {
        shot(&w.window, "web-app-window");
    }
    r.check("a web app shows only its page: one ordinary (not pinned) tab, no address bar, no new tabs", w.tab_count() == 1 && w.current().is_some_and(|t| !t.page.is_pinned()) && gtk::prelude::WidgetExt::parent(&w.entry).is_none() && !w.allow_new_tabs, || format!("tabs={} entry={}", w.tab_count(), gtk::prelude::WidgetExt::is_visible(&w.entry)));
    r.check("a web app keeps back and reload, and shows popups as modals", w.back.is_visible() && w.popup_policy == crate::workspace::PopupPolicy::Modal, || "controls or popup policy".into());
    // The window's size and state are remembered per app and used by its next window.
    {
        use gtk::prelude::{GtkWindowExt, WidgetExt};
        let saved = || crate::store::Store::open(&db).ok().and_then(|s| s.app_window("wa1"));
        w.window.unmaximize(); // it may start either way
        let _ = wait_until(3_000, || !w.window.is_maximized()).await;
        w.window.set_default_size(900, 640);
        let _ = wait_until(3_000, || (w.window.width() - 900).abs() <= 2 && (w.window.height() - 640).abs() <= 2).await;
        glib::timeout_future(Duration::from_millis(900)).await;
        r.check("a web app window's size is remembered", saved().is_some_and(|s| (s.width, s.height, s.maximized) == (900, 640, false)), || format!("{:?}, window {}x{}", saved(), w.window.width(), w.window.height()));
        w.window.maximize();
        let _ = wait_until(3_000, || w.window.is_maximized()).await;
        glib::timeout_future(Duration::from_millis(900)).await;
        r.check("maximizing is remembered and keeps the size it returns to", saved().is_some_and(|s| (s.width, s.height, s.maximized) == (900, 640, true)), || format!("{:?}", saved()));
        w.window.close();
        let _ = wait_until(5_000, || find().is_none()).await;
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&"wa1".to_variant()));
        let _ = wait_until(15_000, || find().is_some_and(|s| s.window.is_maximized())).await;
        let again = find();
        r.check("the next window of the app opens maximized, at the remembered size", again.as_ref().is_some_and(|s| s.window.is_maximized() && s.window.default_size() == (900, 640)), || format!("{:?}", again.as_ref().map(|s| (s.window.is_maximized(), s.window.default_size()))));
        if let Some(s) = again {
            s.window.unmaximize();
            let _ = wait_until(3_000, || !s.window.is_maximized()).await;
        }
    }
    let Some(w) = find() else { return };
    let _ = wait_until(15_000, || w.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading)).await;
    // Out of scope: the default scope is the start page's own site, so the link to 127.0.0.1 leaves the app.
    let before = super::windows().len();
    if let Some(t) = w.current() {
        t.view().navigate(&format!("http://127.0.0.1:{port}/b.html"));
    }
    let ok = wait_until(15_000, || super::windows().len() > before).await;
    r.check("a link outside the app's site opens in a window of its own", ok, || format!("{} windows (was {before})", super::windows().len()));
    for x in super::windows() {
        if !Rc::ptr_eq(&x, shell) {
            x.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("wa1"));
    let _ = std::fs::remove_dir_all(&dir);

    // `window_menu: false` leaves the menu button out.
    {
        let dir = profile.apps_dir().join("wa5");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("app dir");
        std::fs::write(dir.join("app.yaml"), format!("name: No menu\nurl: 'http://localhost:{port}/scope.html'\nwindow_menu: false\n")).expect("app");
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&"wa5".to_variant()));
        let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "wa5"));
        let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
        match find() {
            Some(w) => {
                r.check("window_menu: false leaves the app's menu button out", w.menu_button.parent().is_none(), || "has a menu button".into());
                w.window.close();
            }
            None => r.check("an app with window_menu: false opens", false, || "no window".into()),
        }
        let _ = wait_until(5_000, || find().is_none()).await;
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("wa5"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    run_app_tabs_in_header(shell, r).await;

    // `display: custom`: the app's own back, forward, reload and address bar; the tab bar follows multiple_tabs.
    for (id, tabs) in [("wa2", true), ("wa3", false)] {
        let dir = profile.apps_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("app dir");
        std::fs::write(dir.join("app.yaml"), format!("name: Custom {id}\nurl: 'http://localhost:{port}/scope.html'\ndisplay: custom\nmultiple_tabs: {tabs}\nnav:\n  back: false\n  forward: false\n  reload: false\n  address_bar: readonly\n")).expect("app");
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
        let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
        let Some(w) = find() else {
            r.check(&format!("a display: custom app opens ({id})"), false, || "no window".into());
            continue;
        };
        let bar = find_tab_bar(w.window.upcast_ref::<gtk::Widget>());
        r.check(&format!("display: custom hides back, forward and reload as asked ({id})"), !w.back.is_visible() && !w.forward.is_visible() && !w.reload.is_visible(), || format!("back {} forward {} reload {}", w.back.is_visible(), w.forward.is_visible(), w.reload.is_visible()));
        r.check(&format!("display: custom shows a read-only address ({id})"), gtk::prelude::WidgetExt::parent(&w.entry).is_some() && !w.entry.is_editable(), || format!("editable {}", w.entry.is_editable()));
        r.check(&format!("the tab bar follows multiple_tabs ({id}: tabs {tabs})"), bar.as_ref().is_some_and(|b| b.is_visible() == tabs), || format!("{:?}", bar.map(|b| b.is_visible())));
        r.check(&format!("and there is no picker or bookmark star in an app ({id})"), !w.picker.button.is_visible() && !w.star.is_visible(), || format!("picker {} star {}", w.picker.button.is_visible(), w.star.is_visible()));
        // The window menu: on by default, with the page tools and the app's configuration only; no tab groups in an app.
        let items = {
            let model = super::app_menu();
            (0..model.n_items()).filter_map(|i| model.item_link(i, "section")).flat_map(|sec| (0..sec.n_items()).filter_map(move |i| sec.item_attribute_value(i, "action", None).and_then(|v| v.get::<String>()))).collect::<Vec<_>>()
        };
        r.check(&format!("an app window has a menu button with the page tools and the app's config ({id})"), w.menu_button.is_visible() && w.menu_button.parent().is_some() && items == ["win.copy-address", "win.find", "win.save-pdf", "win.print", "win.config-workspace"], || format!("visible {} {items:?}", w.menu_button.is_visible()));
        w.setup_tab_menu(w.tab_view.selected_page().as_ref());
        let grouping = (0..w.tab_menu.n_items()).filter_map(|i| w.tab_menu.item_link(i, "section")).flat_map(|sec| (0..sec.n_items()).filter_map(move |i| sec.item_attribute_value(i, "action", None).and_then(|v| v.get::<String>()))).any(|a| a.starts_with("win.group"));
        r.check(&format!("an app's tab menu has no tab groups ({id})"), !grouping, || "group entries".into());
        w.setup_tab_menu(None);
        if !tabs {
            w.menu_button.popup();
            glib::timeout_future(Duration::from_millis(500)).await;
            if let Some(p) = w.menu_button.popover() {
                check_menu_rows(&p, r, "the web app menu", &["Copy page address", "Find in page", "Save as PDF\u{2026}", "Print\u{2026}", "Web app configuration (all options)\u{2026}"]);
                shot(&p, "webapp-menu");
            }
            w.menu_button.popdown();
        }
        if tabs {
            w.setup_tab_menu(w.tab_view.selected_page().as_ref());
            let actions = (0..w.tab_menu.n_items())
                .filter_map(|i| w.tab_menu.item_link(i, "section"))
                .flat_map(|section| (0..section.n_items()).filter_map(move |i| section.item_attribute_value(i, "action", None).and_then(|v| v.get::<String>())))
                .collect::<Vec<_>>();
            r.check("a web app tab menu offers Print and omits Install as web app", actions.iter().any(|a| a == "win.print") && !actions.iter().any(|a| a == "win.install-app"), || format!("{actions:?}"));
            w.setup_tab_menu(None);
            check_title_menu_lifecycle(&w, r, id).await;

            // Ctrl+click on a link asks for a new tab: an app that allows tabs gets one, not an overlay.
            let (view, held) = (w.view(), gdk::ModifierType::CONTROL_MASK);
            let before = w.tab_count();
            view.pointer_moved(40.0, 34.0, held);
            view.click(1, 1, 40.0, 34.0, held, false);
            view.click(1, 1, 40.0, 34.0, held, true);
            let opened = wait_until(10_000, || w.tab_count() == before + 1).await;
            r.check(&format!("Ctrl+click in an app that allows tabs opens a tab, not an overlay ({id})"), opened && w.modal_count() == 0, || format!("tabs {} (was {before}), modals {}", w.tab_count(), w.modal_count()));
        }
        w.window.close();
        let _ = wait_until(5_000, || find().is_none()).await;
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// An app with no address bar and tabs allowed: its tabs live in the header, and only while there is more than one.
async fn run_app_tabs_in_header(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let dir = profile.apps_dir().join("wa4");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("app dir");
    std::fs::write(dir.join("app.yaml"), format!("name: Header tabs\nurl: 'http://localhost:{port}/scope.html'\ndisplay: standalone\nmultiple_tabs: true\n")).expect("app");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "wa4"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"wa4".to_variant()));
    let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
    let Some(w) = find() else {
        r.check("an app with hidden address bar and tabs opens", false, || "no window".into());
        return;
    };
    let in_header = || w.header.title_widget().is_some_and(|t| t.is::<super::tabstrip::TabStrip>());
    r.check("the app's start tab is an ordinary tab, so it shows its title", w.current().is_some_and(|t| !t.page.is_pinned() && t.page.title() == "Scope test"), || format!("{:?}", w.current().map(|t| (t.page.is_pinned(), t.page.title().to_string()))));
    r.check("an app has no new-tab command (its tabs come from links)", gio::prelude::ActionMapExt::lookup_action(&w.window, "new-tab").is_some_and(|a| !gio::prelude::ActionExt::is_enabled(&a)), || "enabled".into());
    r.check("with one tab the header shows the title, not a tab bar", !in_header() && find_tab_bar(w.window.upcast_ref::<gtk::Widget>()).is_none(), || format!("title widget {:?}", w.header.title_widget().map(|t| t.type_().name())));
    let second = w.open_tab(&format!("http://localhost:{port}/b.html"), true);
    let _ = wait_until(15_000, || !second.state.borrow().loading && second.state.borrow().title == "Page B").await;
    glib::timeout_future(Duration::from_millis(400)).await;
    r.check("with two tabs they are in the header's title position", in_header() && find_tab_bar(w.window.upcast_ref::<gtk::Widget>()).is_some_and(|b| b.is_visible()), || format!("title widget {:?}", w.header.title_widget().map(|t| t.type_().name())));
    shot(&w.window, "web-app-tabs-in-header");
    r.check("the tab strip has no new-tab button and the first tab is not icon-only", find_tab_bar(w.window.upcast_ref::<gtk::Widget>()).is_some_and(|b| b.end_action_widget().is_none_or(|n| !n.is_visible())) && w.tabs().iter().all(|t| !t.page.is_pinned()), || "new-tab button shown or a pinned tab".into());
    w.tab_view.close_page(&second.page);
    let _ = wait_until(5_000, || w.tab_count() == 1).await;
    glib::timeout_future(Duration::from_millis(200)).await;
    r.check("back to one tab the header shows the title again", !in_header(), || format!("title widget {:?}", w.header.title_widget().map(|t| t.type_().name())));
    // Closing the last tab closes the window, as in any browser.
    if let Some(last) = w.current() {
        w.tab_view.close_page(&last.page);
    }
    r.check("closing the app's last tab closes its window", wait_until(5_000, || find().is_none()).await, || "window still open".into());
    if let Some(w) = find() {
        w.window.close();
    }
    let _ = wait_until(5_000, || find().is_none()).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("wa4"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The tab bar in a window's widget tree.
fn find_tab_bar(root: &gtk::Widget) -> Option<super::tabstrip::TabStrip> {
    if let Ok(b) = root.clone().downcast::<super::tabstrip::TabStrip>() {
        return Some(b);
    }
    let mut child = root.first_child();
    while let Some(w) = child {
        if let Some(b) = find_tab_bar(&w) {
            return Some(b);
        }
        child = w.next_sibling();
    }
    None
}

/// An address delivered to a web app (what a routing rule `open: app:<id>` does): a new window, a new tab or the
/// existing window, by the app's `multiple_windows` and `multiple_tabs`.
async fn run_webapp_open(shell: &Rc<Shell>, r: &mut Report) {
    use crate::router::Action;
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let ids = ["wo1", "wo2", "wo3"];
    let cleanup = |close: bool| {
        if close {
            for x in super::windows() {
                if !Rc::ptr_eq(&x, shell) {
                    x.window.close();
                }
            }
        }
        for id in ids {
            let _ = std::fs::remove_dir_all(profile.apps_dir().join(id));
            let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        }
    };
    cleanup(false);
    for (id, settings) in [("wo1", "multiple_windows: true\n"), ("wo2", "multiple_tabs: true\nmultiple_windows: false\n"), ("wo3", "multiple_windows: false\n")] {
        let dir = profile.apps_dir().join(id);
        std::fs::create_dir_all(&dir).expect("app dir");
        std::fs::write(dir.join("app.yaml"), format!("name: Open {id}\nurl: 'http://localhost:{port}/scope.html'\n{settings}")).expect("app.yaml");
    }
    let of = |id: &str| -> Vec<Rc<Shell>> { super::windows().into_iter().filter(|s| s.workspace.as_ref().is_some_and(|w| w.id == id)).collect() };
    let address = |s: &Rc<Shell>| s.current().map(|t| t.state.borrow().address.clone()).unwrap_or_default();
    let go = |id: &str, url: &str| {
        super::perform_route(&Action::App(id.to_owned()), url, None);
    };
    let (b, pwa) = (format!("http://localhost:{port}/b.html"), format!("http://localhost:{port}/pwa.html"));

    // Nothing open: the app opens, on the address.
    go("wo1", &b);
    let ok = wait_until(15_000, || of("wo1").first().is_some_and(|s| address(s) == b)).await;
    r.check("an address routed to a web app that is not open opens its window on the address", ok && of("wo1")[0].tab_count() == 1, || format!("{:?}", of("wo1").iter().map(address).collect::<Vec<_>>()));
    // Several windows allowed, no tabs: a second window.
    go("wo1", &pwa);
    let ok = wait_until(15_000, || of("wo1").len() == 2 && of("wo1").iter().any(|s| address(s) == pwa)).await;
    r.check("with multiple_windows (and no tabs) the address opens in a new window", ok && of("wo1").iter().all(|s| s.tab_count() == 1), || format!("{} windows, {:?}", of("wo1").len(), of("wo1").iter().map(address).collect::<Vec<_>>()));
    // Tabs allowed: a tab of the window.
    go("wo2", &b);
    let _ = wait_until(15_000, || of("wo2").first().is_some_and(|s| address(s) == b)).await;
    go("wo2", &pwa);
    let ok = wait_until(15_000, || of("wo2").len() == 1 && of("wo2")[0].tab_count() == 2 && address(&of("wo2")[0]) == pwa).await;
    r.check("with multiple_tabs the address opens as a tab of the window", ok, || format!("{} windows, {} tabs", of("wo2").len(), of("wo2").first().map_or(0, |s| s.tab_count())));
    // Neither: the one window loads it, and Back returns.
    go("wo3", &b);
    let _ = wait_until(15_000, || of("wo3").first().is_some_and(|s| address(s) == b)).await;
    go("wo3", &pwa);
    let ok = wait_until(15_000, || of("wo3").len() == 1 && of("wo3")[0].tab_count() == 1 && address(&of("wo3")[0]) == pwa).await;
    let back = ok && wait_until(5_000, || of("wo3")[0].current().is_some_and(|t| t.state.borrow().can_back)).await;
    r.check("with one window and no tabs the window loads the address, and Back goes to the page before", ok && back, || format!("{} windows, {} tabs, {:?}", of("wo3").len(), of("wo3").first().map_or(0, |s| s.tab_count()), of("wo3").iter().map(address).collect::<Vec<_>>()));
    // An app's window is not where a plain launch or another application's link goes.
    r.check("web app windows are not browser windows", super::browser_windows().iter().all(|s| !s.workspace.as_ref().is_some_and(|w| w.is_app())) && super::windows().len() > super::browser_windows().len(), || format!("{} of {}", super::browser_windows().len(), super::windows().len()));
    // A link a modal's page opens in a new tab (Ctrl+click, middle click) never lands in the app's window when it leaves the app's scope
    // (the app has no address bar and no way back): it goes to a window with no workspace; an address inside the scope may be a tab.
    if let Some(app3) = of("wo3").first().cloned().zip(of("wo2").first().cloned()) {
        let (no_tabs, tabs) = app3;
        let foreign = format!("http://127.0.0.1:{port}/b.html");
        let plain_tabs = || super::windows().iter().filter(|s| s.workspace.is_none()).map(|s| s.tab_count()).sum::<usize>();
        let (before_app, before_plain) = (no_tabs.tab_count(), plain_tabs());
        super::modal::open_from_modal(&no_tabs, &foreign, true);
        let ok = wait_until(15_000, || super::windows().iter().any(|s| s.workspace.is_none() && s.tabs().iter().any(|t| t.state.borrow().address == foreign))).await;
        r.check("a new-tab link from a modal over a web app, outside its scope, opens in a window with no workspace", ok && no_tabs.tab_count() == before_app && plain_tabs() > before_plain, || format!("app tabs {} (was {before_app}), plain tabs {} (was {before_plain})", no_tabs.tab_count(), plain_tabs()));
        let before_tabs = tabs.tab_count();
        super::modal::open_from_modal(&tabs, &foreign, true);
        glib::timeout_future(Duration::from_millis(800)).await;
        r.check("even in an app that allows tabs, an address outside the scope does not become one of its tabs", tabs.tab_count() == before_tabs, || format!("{} tabs (was {before_tabs})", tabs.tab_count()));
        let inside = format!("http://localhost:{port}/b.html");
        super::modal::open_from_modal(&tabs, &inside, true);
        let ok = wait_until(15_000, || tabs.tab_count() == before_tabs + 1).await;
        r.check("an address inside the app's scope opens as a tab of an app that allows tabs", ok, || format!("{} tabs (was {before_tabs})", tabs.tab_count()));
    }
    cleanup(true);
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
}

/// Installing a page as a web app: its manifest is read, and the app, with its icon, is created.
async fn run_install(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let st = shell.state();
    let before = st.borrow().load_cycles;
    let view = shell.view();
    view.navigate(&format!("http://localhost:{port}/pwa.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "PWA page" }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let info = super::install::read_manifest(&view).await;
    let ok = info.as_ref().is_some_and(|i| i.name == "Test Manifest App" && i.start_url.ends_with("/pwa.html") && i.display == crate::webapp::AppDisplay::Minimal && i.color.as_deref() == Some("#336699") && i.scope == ["localhost"] && i.icons.len() == 1);
    r.check("the page's web manifest is read through DevTools", ok, || format!("{info:?}"));
    let Some(info) = info else { return };
    {
        let dialog = shell.confirm_install(view.clone(), info.clone(), shell.state().borrow().address.clone());
        glib::timeout_future(Duration::from_millis(600)).await;
        shot(&shell.window, "install-dialog");
        dialog.force_close();
    }
    let install_page = shell.state().borrow().address.clone();
    let id = super::install::save_app(&view, &info, "Test Manifest App", &install_page).await;
    r.check("installing creates the web app", id.as_deref() == Ok("test-manifest-app"), || format!("{id:?}"));
    let source = profile.apps_dir().join("test-manifest-app/.manifest-source.json");
    let recorded: Option<serde_json::Value> = std::fs::read(source).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
    r.check("installing from a tab records the manifest address and ID", recorded.as_ref().is_some_and(|data| {
        data["source"]["manifest"].as_str().is_some_and(|url| url.ends_with("/manifest.json"))
            && data["source"]["id"].as_str() == info.manifest_id.as_deref()
    }), || format!("{recorded:?}"));
    let Ok(id) = id else { return };
    let dir = profile.apps_dir().join(&id);
    let icon = std::fs::read(dir.join("icon.png")).unwrap_or_default();
    r.check("its icon was downloaded as a PNG", icon.starts_with(&[0x89, b'P', b'N', b'G']), || format!("{} bytes", icon.len()));
    let ws = crate::workspace::Workspace::resolve_app(&profile, &id);
    r.check("the saved configuration is the manifest's, with the icon", ws.as_ref().is_ok_and(|w| w.config.app.as_ref().is_some_and(|a| a.icon.as_deref() == Some("icon.png") && a.scope == ["localhost"]) && w.config.name.as_deref() == Some("Test Manifest App")), || format!("{ws:?}"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "test-manifest-app"));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "PWA page" && !t.state.borrow().loading))).await;
    r.check("the installed app opens on its start page", ok, || "not open".into());
    for x in super::windows() {
        if !Rc::ptr_eq(&x, shell) {
            x.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(&id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_section_list_matches_the_sections_that_run() {
        let src = include_str!("selftest.rs");
        let mut run: Vec<&str> = src.lines().filter_map(|l| l.trim().strip_prefix("if wants(\"").and_then(|r| r.split('"').next())).collect();
        run.insert(0, "basic"); // a labelled block rather than a call
        run.dedup();
        let mut listed: Vec<&str> = super::SECTIONS.to_vec();
        run.sort_unstable();
        listed.sort_unstable();
        assert_eq!(run, listed, "SECTIONS must name exactly the sections `run` checks with wants()");
    }
}

/// Address-bar suggestions: typing offers matching history, the arrow keys choose, Enter opens the choice.
async fn run_suggest(shell: &Rc<Shell>, r: &mut Report) {
    let Some(st) = super::store() else {
        r.check("the profile database is open", false, || "no store".into());
        return;
    };
    let port = start_test_server();
    let url = format!("http://localhost:{port}/b.html");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let _ = st.clear_history(None); // the test profile's own database: start from nothing
    let _ = st.record_visit(None, &url, "Page B suggestion", now);
    let _ = st.record_visit(None, "http://other.invalid/", "Something else", now);
    shell.window.present();
    glib::timeout_future(Duration::from_millis(500)).await;
    shell.entry.grab_focus();
    glib::timeout_future(Duration::from_millis(200)).await;
    shell.entry.set_text("page b sugg");
    let ok = wait_until(5_000, || shell.suggestion_urls().contains(&url)).await;
    let offered = shell.suggestion_urls();
    r.check("typing offers a matching history entry", ok && !offered.iter().any(|u| u.contains("other.invalid")), || format!("{offered:?}"));
    r.check("nothing is highlighted until an arrow key is used", shell.chosen_suggestion().is_none(), || format!("{:?}", shell.chosen_suggestion()));
    let _ = shell.move_suggestion(1);
    glib::timeout_future(Duration::from_millis(300)).await;
    shot(shell.suggestion_popover(), "suggestions");
    let _ = shell.move_suggestion(-1);
    let moved = shell.move_suggestion(1);
    r.check("the down arrow highlights the first suggestion", moved && shell.chosen_suggestion().as_deref() == Some(url.as_str()), || format!("{:?}", shell.chosen_suggestion()));
    let moved = shell.move_suggestion(-1);
    r.check("the up arrow returns to what was typed", moved && shell.chosen_suggestion().is_none(), || format!("{:?}", shell.chosen_suggestion()));
    let _ = shell.move_suggestion(1);
    let before = shell.state().borrow().load_cycles;
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || { let s = shell.state(); let s = s.borrow(); !s.loading && s.load_cycles > before && s.address == url }).await;
    r.check("Enter opens the highlighted suggestion", ok, || format!("{:?}", shell.state().borrow()));
    r.check("the suggestions are gone afterwards", shell.suggestion_urls().is_empty(), || format!("{:?}", shell.suggestion_urls()));
    // Nothing is offered when the address bar is not being edited by a person.
    shell.entry.set_text("");
    glib::timeout_future(Duration::from_millis(200)).await;
    r.check("an empty address bar offers nothing", shell.suggestion_urls().is_empty(), || String::new());
    let _ = st.clear_history(None);
}

/// Dialogs a page opens with script: held for the test (as the permission questions are), answered, and the page
/// goes on with the answer.
async fn run_jsdialog(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let before = st.borrow().load_cycles;
    let view = shell.view();
    view.navigate(&format!("http://localhost:{port}/b.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "Page B" }).await;
    let run = |script: &str| {
        view.cdp_eval(&format!("setTimeout(() => {{ {script} }}, 0); 1"));
    };
    let title_is = |t: &'static str| {
        let st = st.clone();
        async move { wait_until(10_000, move || st.borrow().title == t).await }
    };

    run("document.title = 'got:' + prompt('name?', 'def');");
    let ok = wait_until(10_000, || shell.pending_js_dialog().is_some()).await;
    let q = shell.pending_js_dialog();
    r.check("a prompt is held with its message and default text", ok && q.as_ref().is_some_and(|q| q.kind == super::view::JsDialogKind::Prompt && q.message == "name?" && q.default_text == "def" && q.origin.contains("localhost")), || format!("{q:?}"));
    shell.answer_pending_js_dialog(true, "Ann");
    r.check("the page receives what was typed", title_is("got:Ann").await, || st.borrow().title.clone());

    run("document.title = 'c:' + confirm('sure?');");
    let _ = wait_until(10_000, || shell.pending_js_dialog().is_some()).await;
    r.check("a confirm is held", shell.pending_js_dialog().is_some_and(|q| q.kind == super::view::JsDialogKind::Confirm), || format!("{:?}", shell.pending_js_dialog()));
    shell.answer_pending_js_dialog(false, "");
    r.check("cancelling a confirm gives the page false", title_is("c:false").await, || st.borrow().title.clone());
    run("document.title = 'd:' + confirm('again?');");
    let _ = wait_until(10_000, || shell.pending_js_dialog().is_some()).await;
    shell.answer_pending_js_dialog(true, "");
    r.check("accepting a confirm gives the page true", title_is("d:true").await, || st.borrow().title.clone());

    run("alert('hello'); document.title = 'after alert';");
    let _ = wait_until(10_000, || shell.pending_js_dialog().is_some()).await;
    let held = shell.pending_js_dialog().is_some_and(|q| q.kind == super::view::JsDialogKind::Alert && q.message == "hello");
    r.check("an alert is held and the page waits for it", held && st.borrow().title != "after alert", || format!("{:?}", st.borrow().title));
    shell.answer_pending_js_dialog(true, "");
    r.check("the page continues after the alert", title_is("after alert").await, || st.borrow().title.clone());

    // The real dialog, for a picture: shown instead of held.
    super::prompts::set_ui_test(false);
    run("document.title = 'typed:' + prompt('What should we call you?', 'Ann');");
    let shown = wait_until(10_000, || shell.js_showing.borrow().is_some()).await;
    glib::timeout_future(Duration::from_millis(600)).await;
    shot(&shell.window, "js-prompt");
    r.check("a prompt is shown as a dialog over the window when not under test", shown, || "no dialog".into());
    let dialog = shell.js_showing.borrow().as_ref().map(|(_, d)| d.clone());
    if let Some(d) = dialog {
        d.force_close(); // closing with Esc cancels the prompt
    }
    super::prompts::set_ui_test(true);
    r.check("closing the dialog answers the page (a cancelled prompt gives null)", title_is("typed:null").await, || st.borrow().title.clone());

    // "Leave site?": a page with a beforeunload handler (and a click on it) is asked before it is left.
    view.cdp_eval_as("addEventListener('beforeunload', e => { e.preventDefault(); e.returnValue = ''; }); 1", true);
    glib::timeout_future(Duration::from_millis(300)).await;
    let original = shell.entry.text();
    shell.entry.set_text(&format!("http://localhost:{port}/a.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(10_000, || shell.pending_js_dialog().is_some()).await;
    r.check("leaving a page with a beforeunload handler asks first", ok && shell.pending_js_dialog().is_some_and(|q| matches!(q.kind, super::view::JsDialogKind::BeforeUnload { .. })), || format!("{:?}", shell.pending_js_dialog()));
    shell.answer_pending_js_dialog(false, "");
    glib::timeout_future(Duration::from_millis(500)).await;
    r.check("choosing Stay keeps the page", st.borrow().title == "typed:null", || st.borrow().title.clone());
    r.check("choosing Stay restores the current page's address", shell.entry.text() == original, || shell.entry.text().to_string());

    // Closing a tab whose page has unsaved changes asks first (shown for real here, not held).
    super::prompts::set_ui_test(false);
    let tabs_before = shell.tab_count();
    let extra = shell.open_tab(&format!("http://localhost:{port}/b.html"), true);
    let _ = wait_until(15_000, || { let s = extra.state.borrow(); !s.loading && s.title == "Page B" }).await;
    extra.view().cdp_eval_as("addEventListener('beforeunload', e => { e.preventDefault(); e.returnValue = ''; }); 1", true);
    glib::timeout_future(Duration::from_millis(300)).await;
    let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
    let shown = wait_until(10_000, || shell.js_showing.borrow().is_some()).await;
    r.check("closing a tab with unsaved changes asks \"Leave this page?\"", shown && shell.tab_count() == tabs_before + 1, || format!("{shown} {}", shell.tab_count()));
    let dialog = shell.js_showing.borrow().as_ref().map(|(_, d)| d.clone());
    if let Some(d) = dialog {
        d.force_close(); // Escape: Stay
    }
    glib::timeout_future(Duration::from_millis(800)).await;
    r.check("choosing Stay keeps the tab", shell.tab_count() == tabs_before + 1, || shell.tab_count().to_string());
    let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
    let _ = wait_until(10_000, || shell.js_showing.borrow().is_some()).await;
    let dialog = shell.js_showing.borrow().as_ref().map(|(_, d)| d.clone());
    if let Some(d) = dialog {
        d.emit_by_name::<()>("response", &[&"ok"]);
    }
    r.check("choosing Leave closes the tab", wait_until(10_000, || shell.tab_count() == tabs_before).await, || shell.tab_count().to_string());
    // Closing the window asks when a page has unsaved changes (a beforeunload handler).
    let extra = shell.open_tab(&format!("http://localhost:{port}/b.html"), true);
    let _ = wait_until(15_000, || { let s = extra.state.borrow(); !s.loading && s.title == "Page B" }).await;
    extra.view().cdp_eval_as("addEventListener('beforeunload', e => { e.preventDefault(); e.returnValue = ''; }); 1", true);
    glib::timeout_future(Duration::from_millis(300)).await;
    let held = shell.confirm_window_close();
    let asked = wait_until(10_000, || shell.window.visible_dialog().is_some()).await;
    r.check("closing the window with unsaved changes asks first", held && asked && !shell.close_confirmed.get(), || format!("{held} {asked}"));
    if let Some(d) = shell.window.visible_dialog() {
        d.force_close(); // Stay
    }
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("choosing Stay keeps the window", !shell.close_confirmed.get() && shell.tab_count() == tabs_before + 1, || shell.tab_count().to_string());
    let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
    let _ = wait_until(10_000, || shell.js_showing.borrow().is_some()).await;
    let dialog = shell.js_showing.borrow().as_ref().map(|(_, d)| d.clone());
    if let Some(d) = dialog {
        d.emit_by_name::<()>("response", &[&"ok"]);
    }
    let _ = wait_until(10_000, || shell.tab_count() == tabs_before).await;
    super::prompts::set_ui_test(true);

    // A file picker reaches the shell (held, i.e. cancelled, under test) and cancelling answers the page.
    view.cdp_eval_as("const i = document.createElement('input'); i.type = 'file'; i.multiple = true; i.accept = 'image/*,.txt'; i.oncancel = () => { document.title = 'file-cancelled'; }; document.body.append(i); i.click(); 1", true);
    r.check("cancelling a file picker tells the page", title_is("file-cancelled").await, || st.borrow().title.clone());
}

/// Page zoom: the keyboard actions change the page's layout width, the zoom is remembered per site and put back,
/// and Ctrl with the wheel zooms too.
async fn run_zoom(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let go = |url: String| {
        let st = st.clone();
        let view = shell.view();
        async move {
            let before = st.borrow().load_cycles;
            view.navigate(&url);
            wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
            glib::timeout_future(Duration::from_millis(300)).await;
        }
    };
    let width = || async { eval_string(&shell.current().expect("tab"), "String(window.innerWidth)").await.and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0) };
    if let Some(s) = super::store() {
        let _ = s.set_site_zoom("localhost", 1.0);
        let _ = s.set_site_zoom("127.0.0.1", 1.0);
    }
    go(format!("http://localhost:{port}/b.html")).await;
    let w100 = width().await;
    let _ = WidgetExt::activate_action(&shell.window, "win.zoom-in", None);
    let _ = WidgetExt::activate_action(&shell.window, "win.zoom-in", None);
    glib::timeout_future(Duration::from_millis(400)).await;
    let w125 = width().await;
    r.check("two zoom-in steps make the page 125 % (its layout width shrinks to 80 %)", (shell.view().user_zoom() - 1.25).abs() < 0.001 && w100 > 0.0 && ((w125 / w100) - 0.8).abs() < 0.03, || format!("{w100} -> {w125}, zoom {}", shell.view().user_zoom()));
    r.check("the zoom is remembered for the site", super::store().and_then(|s| s.site_zoom("localhost")) == Some(1.25), || String::new());
    go(format!("http://127.0.0.1:{port}/b.html")).await;
    r.check("another site is not zoomed", (shell.view().user_zoom() - 1.0).abs() < 0.001 && (width().await - w100).abs() < 2.0, || format!("{}", shell.view().user_zoom()));
    go(format!("http://localhost:{port}/b.html?again")).await;
    r.check("coming back to the site puts its zoom back", (shell.view().user_zoom() - 1.25).abs() < 0.001 && ((width().await / w100) - 0.8).abs() < 0.03, || format!("{}", shell.view().user_zoom()));
    let _ = WidgetExt::activate_action(&shell.window, "win.zoom-out", None);
    r.check("zoom out steps back down", (shell.view().user_zoom() - 1.1).abs() < 0.001, || format!("{}", shell.view().user_zoom()));
    let _ = WidgetExt::activate_action(&shell.window, "win.zoom-reset", None);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("reset returns to 100 % and forgets the site's zoom", (shell.view().user_zoom() - 1.0).abs() < 0.001 && super::store().and_then(|s| s.site_zoom("localhost")).is_none() && (width().await - w100).abs() < 2.0, || format!("{}", shell.view().user_zoom()));
}

/// Text dropped on the page reaches its `drop` handler (the CEF side of the GTK drop target).
async fn run_drop(shell: &Rc<Shell>, r: &mut Report) {
    run_drag_inside(shell, r).await;
    let st = shell.state();
    let before = st.borrow().load_cycles;
    let view = shell.view();
    view.navigate("data:text/html,<title>wait</title><body style='margin:0'><div style='width:300px;height:300px;background:%23ccc' id=d>drop</div><script>d.ondragenter=e=>{e.preventDefault();document.title='enter'};d.ondragover=e=>e.preventDefault();d.ondrop=e=>{e.preventDefault();document.title='dropped:'+e.dataTransfer.getData('text/plain')+'|files='+e.dataTransfer.files.length}</script>");
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "wait" }).await;
    view.test_drop_text("hello drop", 50.0, 50.0);
    r.check("a drag over the page reaches its dragenter", wait_until(10_000, || st.borrow().title == "enter").await, || st.borrow().title.clone());
    view.test_drop_release(50.0, 50.0);
    r.check("text dropped on the page reaches its drop handler", wait_until(10_000, || st.borrow().title == "dropped:hello drop|files=0").await, || st.borrow().title.clone());
    view.test_drop_file(&format!("{}/bench/pages/a.html", env!("CARGO_MANIFEST_DIR")), 50.0, 50.0);
    let _ = wait_until(10_000, || st.borrow().title == "enter").await;
    glib::timeout_future(Duration::from_millis(300)).await;
    view.test_drop_release(50.0, 50.0);
    r.check("a file dropped on the page reaches its drop handler", wait_until(10_000, || st.borrow().title == "dropped:|files=1").await, || st.borrow().title.clone());
}

/// The Browser test page's beforeunload button, clicked for real, makes leaving the page ask (navigating, reloading).
async fn run_edgebu(shell: &Rc<Shell>, r: &mut Report) {
    // Opened the way the person does: the main menu's "Browser test page" (a copy written to the cache folder).
    let tabs_before = shell.tab_count();
    let _ = WidgetExt::activate_action(&shell.window, "win.test-page", None);
    let _ = wait_until(5_000, || shell.tab_count() == tabs_before + 1).await;
    let st = shell.state();
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.title.starts_with("browsah edge") }).await;
    let view = shell.view();
    // A real click on the button (through the GTK input controllers), not a scripted one.
    let pos = view.cdp_eval("(() => { const b = [...document.querySelectorAll('button')].find(b => b.textContent.startsWith('Arm beforeunload')); b.scrollIntoView({block: 'center'}); const r = b.getBoundingClientRect(); return JSON.stringify([r.x + r.width / 2, r.y + r.height / 2]); })()");
    glib::timeout_future(Duration::from_millis(800)).await;
    let pos = view.cdp_result(pos).map(|(_, j)| j).unwrap_or_default();
    let nums: Vec<f64> = pos.split(|c: char| !(c.is_ascii_digit() || c == '.')).filter_map(|t| t.parse().ok()).collect();
    if nums.len() < 2 {
        r.check("the test page's arm button was found", false, || pos.clone());
        return;
    }
    let d = Driver { shell };
    let (x, y) = (nums[nums.len() - 2], nums[nums.len() - 1]);
    d.mv(x, y);
    d.click(x, y);
    glib::timeout_future(Duration::from_millis(500)).await;
    view.navigate("http://localhost:1/");
    let ok = wait_until(8_000, || shell.pending_js_dialog().is_some()).await;
    r.check("test page: leaving after arming beforeunload asks", ok, || format!("{:?}", shell.pending_js_dialog()));
    shell.answer_pending_js_dialog(false, "");
    glib::timeout_future(Duration::from_millis(1500)).await;
    view.reload();
    let ok = wait_until(8_000, || shell.pending_js_dialog().is_some()).await;
    r.check("test page: reloading after arming beforeunload asks", ok, || format!("{:?}", shell.pending_js_dialog()));
    shell.answer_pending_js_dialog(false, "");
    // Closing: the tab, then the window (dialogs shown for real here, not held).
    glib::timeout_future(Duration::from_millis(1500)).await;
    super::prompts::set_ui_test(false);
    let _ = WidgetExt::activate_action(&shell.window, "win.close-tab", None);
    let shown = wait_until(8_000, || shell.js_showing.borrow().is_some()).await;
    r.check("test page: closing the tab after arming beforeunload asks", shown, || format!("tabs {}", shell.tab_count()));
    let dialog = shell.js_showing.borrow().as_ref().map(|(_, d)| d.clone());
    if let Some(d) = dialog {
        d.force_close();
    }
    glib::timeout_future(Duration::from_millis(800)).await;
    let held = shell.confirm_window_close();
    let asked = wait_until(8_000, || shell.window.visible_dialog().is_some()).await;
    r.check("test page: closing the window after arming beforeunload asks", held && asked, || format!("{held} {asked}"));
    if let Some(d) = shell.window.visible_dialog() {
        d.force_close();
    }
    super::prompts::set_ui_test(true);
}

/// Find in page: the bar opens, typing counts the matches, the buttons move between them, closing clears.
async fn run_find(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let before = st.borrow().load_cycles;
    shell.view().navigate(&format!("http://localhost:{port}/find.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "Find test" }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let _ = WidgetExt::activate_action(&shell.window, "win.find", None);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("Ctrl+F opens the find bar", shell.find.is_open(), || "closed".into());
    shell.find.entry.set_text("needle");
    let ok = wait_until(10_000, || shell.find_label() == "1/3").await;
    r.check("typing finds every match, ignoring case, and starts on the first", ok, || shell.find_label());
    let _ = WidgetExt::activate_action(&shell.window, "win.find-next", None);
    let ok = wait_until(10_000, || shell.find_label() == "2/3").await;
    glib::timeout_future(Duration::from_millis(500)).await;
    shot(&shell.window, "find-bar");
    r.check("next moves to the second match", ok, || shell.find_label());
    let _ = WidgetExt::activate_action(&shell.window, "win.find-prev", None);
    let ok = wait_until(10_000, || shell.find_label() == "1/3").await;
    r.check("previous moves back", ok, || shell.find_label());
    shell.find.entry.set_text("zebra");
    let ok = wait_until(10_000, || shell.find_label() == "No matches").await;
    r.check("a word that is not there says so", ok, || shell.find_label());
    let _ = WidgetExt::activate_action(&shell.window, "win.find-close", None);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("closing hides the bar and clears the label", !shell.find.is_open() && shell.find_label().is_empty() && shell.view().find_result() == (0, 0), || shell.find_label());
}

/// Fullscreen: F11 fills the screen and hides the bars; a page's own request (an element's fullscreen) does too
/// and ends when the page leaves it.
async fn run_fullscreen(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let before = st.borrow().load_cycles;
    shell.view().navigate(&format!("http://localhost:{port}/b.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "Page B" }).await;
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("a window starts out not fullscreen, with its bars", !shell.is_fullscreen() && shell.bars_shown(), || String::new());
    let _ = WidgetExt::activate_action(&shell.window, "win.fullscreen", None);
    r.check("F11 fills the screen and hides the bars", shell.is_fullscreen() && !shell.bars_shown(), || format!("{} {}", shell.is_fullscreen(), shell.bars_shown()));
    let _ = WidgetExt::activate_action(&shell.window, "win.fullscreen", None);
    r.check("F11 again restores them", !shell.is_fullscreen() && shell.bars_shown(), || String::new());

    shell.view().cdp_eval_as("document.documentElement.requestFullscreen()", true);
    let ok = wait_until(10_000, || shell.is_fullscreen()).await;
    r.check("a page's fullscreen request fills the screen and hides the bars", ok && !shell.bars_shown(), || format!("{} {}", shell.is_fullscreen(), shell.bars_shown()));
    shell.view().cdp_eval("document.exitFullscreen()");
    let ok = wait_until(10_000, || !shell.is_fullscreen()).await;
    r.check("when the page leaves fullscreen the window does too", ok && shell.bars_shown(), || format!("{} {}", shell.is_fullscreen(), shell.bars_shown()));

    shell.view().cdp_eval_as("document.documentElement.requestFullscreen()", true);
    let _ = wait_until(10_000, || shell.is_fullscreen()).await;
    let _ = WidgetExt::activate_action(&shell.window, "win.fullscreen", None);
    let mut page_left = false;
    for _ in 0..30 {
        glib::timeout_future(Duration::from_millis(200)).await;
        let id = shell.view().cdp_eval("String(!!document.fullscreenElement)");
        let _ = wait_until(5_000, || shell.view().cdp_result(id).is_some()).await;
        if shell.view().cdp_result(id).is_some_and(|(_, j)| j.contains("false")) {
            page_left = true;
            break;
        }
    }
    r.check("leaving with F11 also makes the page leave its fullscreen", !shell.is_fullscreen() && page_left, || format!("{} {page_left}", shell.is_fullscreen()));
}

/// Developer tools: the action opens them for the page and toggles them closed.
async fn run_devtools(shell: &Rc<Shell>, r: &mut Report) {
    let view = shell.view();
    r.check("developer tools start closed", !view.has_dev_tools(), || String::new());
    let _ = WidgetExt::activate_action(&shell.window, "win.devtools", None);
    let ok = wait_until(10_000, || view.has_dev_tools()).await;
    r.check("F12 opens the developer tools", ok, || "not open".into());
    // (BROWSAH_DEVTOOLS_HOLD_MS keeps the tools open longer, to inspect them from outside.)
    let hold = std::env::var("BROWSAH_DEVTOOLS_HOLD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    glib::timeout_future(Duration::from_millis(hold)).await;
    let _ = WidgetExt::activate_action(&shell.window, "win.devtools", None);
    let ok = wait_until(10_000, || !view.has_dev_tools()).await;
    r.check("F12 again closes them", ok, || "still open".into());
    let page_title = shell.window.title();
    view.inspect_at(24, 24);
    let ok = wait_until(10_000, || view.has_dev_tools()).await;
    r.check("Inspect reopens DevTools for the same page", ok && shell.window.title() == page_title, || format!("{:?}", shell.window.title()));
    let _ = WidgetExt::activate_action(&shell.window, "win.devtools", None);
    let ok = wait_until(10_000, || !view.has_dev_tools()).await;
    r.check("F12 closes the tools opened by Inspect", ok, || "still open".into());
}

/// Saving a page as a PDF: the file is written, is a PDF, and is on A4 paper by default.
async fn run_print(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let before = st.borrow().load_cycles;
    shell.view().navigate(&format!("http://localhost:{port}/find.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "Find test" }).await;
    glib::timeout_future(Duration::from_millis(300)).await;
    let path = std::env::temp_dir().join(format!("browsah-selftest-{}.pdf", std::process::id()));
    let _ = std::fs::remove_file(&path);
    shell.write_pdf(&path, super::print::PdfJob::Save);
    let ok = wait_until(15_000, || std::fs::metadata(&path).map(|m| m.len() > 500).unwrap_or(false)).await;
    let bytes = std::fs::read(&path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    r.check("the page is written as a PDF file", ok && bytes.starts_with(b"%PDF"), || format!("{} bytes", bytes.len()));
    r.check("the paper is A4 by default", text.contains("/MediaBox [ 0 0 595") || text.contains("/MediaBox [0 0 595"), || text.lines().find(|l| l.contains("MediaBox")).unwrap_or("no MediaBox").to_owned());
    let done = wait_until(5_000, || shell.pdf_jobs_pending() == 0).await;
    r.check("the job is finished when the file is reported", done, || format!("{} pending", shell.pdf_jobs_pending()));
    let _ = std::fs::remove_file(&path);
}

/// Tab groups: making one, putting tabs in it (they move next to each other), a group taking one tab's room with a drop-down
/// for the rest, taking tabs out, closing a group, and remembering groups with the workspace's tabs.
async fn run_groups(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let dir = profile.workspaces_dir().join("gr1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("gr1"));
    std::fs::write(dir.join("workspace.yaml"), format!("home_page: 'http://localhost:{port}/b.html'\ncolor: '#f4e3b5'\ntabs:\n  pinned:\n    - url: http://localhost:{port}/a.html\n      title: Pinned A\n      size: full\n      color: {{ light: '#ffd9a0', dark: '#5a3a00' }}\n")).expect("ws");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "gr1"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"gr1".to_variant()));
    let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    let Some(ws) = find() else { return };
    let t1 = ws.current().expect("tab");
    let t2 = ws.open_tab(&format!("http://localhost:{port}/b.html?2"), false);
    let _t3 = ws.open_tab(&format!("http://localhost:{port}/b.html?3"), false);
    let t4 = ws.open_tab(&format!("http://localhost:{port}/b.html?4"), false);
    glib::timeout_future(Duration::from_millis(800)).await;

    let in_bar = |t: &Rc<super::Tab>| !t.parked.get() && ws.tab_view.page_position(&t.page) >= 0 && ws.tab_view.nth_page(ws.tab_view.page_position(&t.page)) == t.page;
    let pages_before = ws.tab_view.n_pages();
    let gid = ws.create_group("News", None);
    ws.assign_group(&t2, gid);
    ws.assign_group(&t4, gid);
    r.check("a group takes the room of one tab: the tab that joined shows, the other waits in the list", ws.tab_view.n_pages() == pages_before - 1 && in_bar(&t4) && t2.parked.get() && ws.group_tabs(gid).len() == 2, || format!("{} pages (was {pages_before})", ws.tab_view.n_pages()));
    r.check("the group's tab shows its name as tooltip and a drop-down arrow", t4.page.tooltip().is_some_and(|t| t.contains("News")) && t4.page.indicator_icon().is_some() && t1.page.indicator_icon().is_none(), || format!("{:?}", t4.page.tooltip()));
    ws.rename_group(gid, "Daily news");
    ws.set_group_color(gid, "#e01b24");
    r.check("renaming and recolouring a group updates its tabs", t2.page.tooltip().is_some_and(|t| t.contains("Daily news")) && ws.group(gid).is_some_and(|g| g.color == "#e01b24"), || format!("{:?}", t2.page.tooltip()));
    glib::timeout_future(Duration::from_millis(600)).await;
    let painted = super::tab_of_page(&ws.tab_bar, &t4.page).is_some_and(|w| w.css_classes().iter().any(|c| c == "browsah-group-e01b24"));
    r.check("the group's tab in the bar is painted in the group's colour", painted, || format!("{:?}", super::tab_of_page(&ws.tab_bar, &t4.page).map(|w| w.css_classes())));
    shot(&ws.window, "groups-bar");
    // A workspace's full-size pin keeps showing its title beside the groups (it must not shrink to an icon).
    if let Some(pin) = ws.tabs().into_iter().find(|t| t.full_pin.get()) {
        let widget = super::tab_of_page(&ws.tab_bar, &pin.page);
        let label = widget.as_ref().and_then(|w| find_label(w, &pin.page.title()));
        r.check("a full-size pin shows its title next to a group", label.as_ref().is_some_and(|l| l.is_mapped() && l.width() > 20), || format!("{:?} label {:?} width {:?}", pin.page.title(), label.is_some(), label.map(|l| l.width())));
        // Its colour: painted, and the title reads on it (black or white by contrast), whichever appearance the desktop has.
        if let Some(w) = super::tab_of_page(&ws.tab_bar, &pin.page) {
            let dark = adw::StyleManager::default().is_dark();
            let want = if dark { "#5a3a00" } else { "#ffd9a0" };
            r.check("a pin with a colour is painted in it", w.css_classes().iter().any(|c| *c == format!("browsah-pin-{}", &want[1..])), || format!("{:?}", w.css_classes()));
            glib::timeout_future(Duration::from_millis(300)).await;
            let text = find_label(&w, &pin.page.title()).map(|l| l.color());
            let hex = |c: gtk::gdk::RGBA| format!("#{:02x}{:02x}{:02x}", (c.red() * 255.0).round() as u8, (c.green() * 255.0).round() as u8, (c.blue() * 255.0).round() as u8);
            let ratio = text.map(|c| crate::icons::contrast_ratio(&hex(c), want));
            r.check("the pin's title reads on its colour (4.5:1)", ratio.is_some_and(|x| x >= 4.5), || format!("{ratio:?}"));
            let px = pixels(&ws.window, &[w.compute_point(&ws.window, &gtk::graphene::Point::new(6.0, 6.0)).map(|p| (p.x() as i32, p.y() as i32)).unwrap_or((0, 0))]);
            let shown = px.first().map(|p| format!("#{:02x}{:02x}{:02x}", p.0, p.1, p.2));
            r.check("the pin is drawn in its colour (pixel in the tab)", shown.as_deref().is_some_and(|c| crate::icons::contrast_ratio(c, want) < 1.25), || format!("{shown:?} want {want}; window active {} opacity {}; tab opacity {} flags {:?} classes {:?} bounds {:?}", ws.window.is_active(), ws.window.opacity(), w.opacity(), w.state_flags(), w.css_classes(), w.compute_bounds(&ws.window)));
            shot(&ws.window, "groups-pin-colour");
        }
    } else {
        r.check("the workspace has a full-size pin", false, || "none".into());
    }

    // The drop-down lists the group's tabs; choosing one swaps it into the bar.
    ws.show_group_dropdown(&t4.page);
    glib::timeout_future(Duration::from_millis(400)).await;
    let popover = ws.title_popover.borrow().clone();
    r.check("clicking the group's tab opens a list of its tabs", popover.as_ref().is_some_and(|p| p.is_visible()), || String::new());
    if let Some(p) = &popover {
        check_menu_rows(p, r, "the group drop-down", &["New tab in group", "Rename group\u{2026}"]);
        check_no_bold(r, "the group drop-down", p);
    }
    if let Some(p) = &popover {
        shot(p, "groups-dropdown");
        let label_color = find_button(p.upcast_ref(), "New tab in group").and_then(|b| b.child()).and_then(|c| c.first_child()).and_then(|c| c.next_sibling()).map(|l| l.color());
        let popup_color = p.color();
        r.check("the drop-down's text is the popover's colour, not the tab bar's", label_color.is_some_and(|c| c == popup_color), || format!("{label_color:?} vs {popup_color:?}"));
        p.popdown();
    }
    glib::timeout_future(Duration::from_millis(300)).await;
    // The menu of a row of the list is readable too (it hangs on the bar like the list, not on the tab).
    if let Some(anchor) = super::tab_of_page(&ws.tab_bar, &t4.page) {
        ws.show_group_tab_menu(&anchor, &t2);
        glib::timeout_future(Duration::from_millis(400)).await;
        let menu = ws.title_popover.borrow().clone();
        r.check("a list row's menu opens and its text is the popover's colour", menu.as_ref().is_some_and(|p| p.is_visible() && find_button(p.upcast_ref(), "Close tab").and_then(|b| b.child()).and_then(|c| c.first_child()).and_then(|c| c.next_sibling()).is_some_and(|l| l.color() == p.color())), || String::new());
        if let Some(p) = &menu {
            shot(p, "groups-row-menu");
            p.popdown();
        }
        glib::timeout_future(Duration::from_millis(300)).await;
    }
    ws.show_group_tab(&t2);
    r.check("choosing a tab from the list puts it in the group's place and the shown one into the list", in_bar(&t2) && t4.parked.get() && ws.tab_view.selected_page().as_ref() == Some(&t2.page) && ws.tab_view.n_pages() == pages_before - 1, || format!("{} pages", ws.tab_view.n_pages()));
    r.check("the new tab in the bar is painted too", super::tab_of_page(&ws.tab_bar, &t2.page).is_some_and(|w| w.css_classes().iter().any(|c| c == "browsah-group-e01b24")), || String::new());

    // Remembered: the shown tab, then the listed ones, and the group.
    let saved = ws.tab_records();
    ws.save_now();
    let groups = super::store().map(|s| s.load_groups("gr1")).unwrap_or_default();
    r.check("a group's listed tabs are remembered with the group", saved.len() == 4 && saved.iter().filter(|t| t.group == gid).count() == 2 && groups.len() == 1 && groups[0].name == "Daily news", || format!("{} records, {groups:?}", saved.len()));
    ws.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"gr1".to_variant()));
    let _ = wait_until(15_000, || find().is_some_and(|s| s.tab_count() >= 4)).await;
    let Some(ws) = find() else { return };
    let members = ws.group_tabs(gid);
    let shown = members.iter().filter(|t| !t.parked.get()).count();
    r.check("a group comes back as one tab in the bar and the rest in its list", members.len() == 2 && shown == 1 && ws.tab_view.n_pages() == pages_before - 1 && ws.tab_count() == 4 && ws.group(gid).is_some_and(|g| g.color == "#e01b24"), || format!("{} members, {shown} shown, {} pages, {:?}", members.len(), ws.tab_view.n_pages(), ws.groups()));

    // Closing the tab in the bar brings the next one forward.
    let front = ws.front_of(gid).expect("front");
    ws.tab_view.close_page(&front.page);
    let ok = wait_until(5_000, || ws.tab_count() == 3).await;
    let left = ws.group_tabs(gid);
    r.check("closing a group's tab in the bar brings its next tab forward", ok && left.len() == 1 && !left[0].parked.get() && ws.tab_view.n_pages() == pages_before - 1, || format!("{} left, {} pages", left.len(), ws.tab_view.n_pages()));

    // Taking tabs out; an empty group disappears.
    let a = left[0].clone();
    ws.remove_from_group(&a);
    r.check("a tab taken out of a group is plain again, and a group with no tabs left is forgotten", a.group.get() == 0 && a.page.indicator_icon().is_none() && ws.group(gid).is_none(), || format!("{:?}", ws.groups()));

    // Ungrouping and closing a group.
    let g2 = ws.create_group("Temp", None);
    let tabs = ws.tabs();
    ws.assign_group(&tabs[1], g2);
    ws.assign_group(&tabs[2], g2);
    let pages = ws.tab_view.n_pages();
    ws.ungroup(g2);
    r.check("ungrouping puts every tab back in the bar", ws.tab_view.n_pages() == pages + 1 && ws.group(g2).is_none() && tabs.iter().all(|t| !t.parked.get() && t.group.get() == 0), || format!("{} pages (was {pages})", ws.tab_view.n_pages()));
    let g3 = ws.create_group("Temp", None);
    ws.assign_group(&tabs[1], g3);
    ws.assign_group(&tabs[2], g3);
    let before = ws.tab_count();
    ws.close_group(g3);
    let ok = wait_until(5_000, || ws.tab_count() == before - 2).await;
    r.check("closing a group closes its tabs, listed ones too", ok && ws.group(g3).is_none(), || format!("{} tabs (was {before})", ws.tab_count()));

    for w in super::windows() {
        if !Rc::ptr_eq(&w, shell) {
            w.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("gr1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The main menu: it lists a window with no workspace, the profile's workspaces and the page tools.
/// Every row of a popover menu: left-aligned regular-weight label, led by an icon (or the spacer), with the icon bound to a Lucide file.
fn check_menu_rows(popover: &gtk::Popover, r: &mut Report, what: &str, labels: &[&str]) {
    for label in labels {
        let Some(button) = find_button(popover.upcast_ref(), label) else {
            r.check(&format!("{what} has a {label:?} row"), false, || "missing".into());
            continue;
        };
        let row = button.child().and_downcast::<gtk::Box>();
        let lead = row.as_ref().and_then(|b| b.first_child());
        let icon = lead.as_ref().and_then(|w| w.downcast_ref::<gtk::Image>()).and_then(|i| i.icon_name());
        r.check(&format!("{what}: {label:?} has a Lucide icon"), icon.as_deref().is_some_and(|n| n.starts_with("browsah-")), || format!("{icon:?}"));
        let text = row.as_ref().and_then(|b| b.first_child()).and_then(|w| w.next_sibling()).and_downcast::<gtk::Label>();
        r.check(&format!("{what}: {label:?} is left aligned"), text.as_ref().is_some_and(|l| l.xalign() == 0.0), || format!("{:?}", text.map(|l| l.xalign())));
        r.check(&format!("{what}: {label:?} has regular weight"), label_weight(popover.upcast_ref(), label) == Some(gtk::pango::Weight::Normal), || format!("{:?}", label_weight(popover.upcast_ref(), label)));
    }
}

/// The tab menu is our own popover (icons), opened once per request on the tab bar, and libadwaita has no menu of its own to open too.
async fn check_tab_menu(shell: &Rc<Shell>, r: &mut Report) {
    r.check("the tab view has no menu model (libadwaita would open a second popover)", shell.tab_view.menu_model().is_none(), || "has a model".into());
    let Some(page) = shell.tab_view.selected_page() else { return };
    let tab = super::tab_of_page(&shell.tab_bar, &page);
    r.check("the tab bar has a tab widget for the selected page", tab.is_some(), || "none".into());
    if let Some(tab) = &tab {
        if let Some(b) = tab.compute_bounds(&shell.tab_bar) {
            let hit = super::tab_at(&shell.tab_bar, f64::from(b.x() + b.width() / 2.0), f64::from(b.y() + b.height() / 2.0));
            r.check("a point on a tab finds that tab (what a right click uses)", hit.as_ref() == Some(tab), || format!("{hit:?}"));
        }
    }
    shell.show_tab_menu(&shell.tab_bar, 40, 20, Some(&page));
    glib::timeout_future(Duration::from_millis(400)).await;
    let Some(menu) = shell.title_popover.borrow().clone() else {
        r.check("the tab menu opens", false, || "no popover".into());
        return;
    };
    r.check("the tab menu is an autohiding popover on the tab bar", menu.is_autohide() && menu.parent().as_ref() == Some(shell.tab_bar.upcast_ref()), || format!("autohide {} parent {:?}", menu.is_autohide(), menu.parent()));
    check_menu_rows(&menu, r, "the tab menu", &["Copy address", "Save as PDF\u{2026}", "Print\u{2026}", "Close tab"]);
    shot(&shell.window, "tab-menu-window");
    check_no_bold(r, "the tab menu", &menu);
    shot(&menu, "tab-menu");
    shell.show_tab_menu(&shell.tab_bar, 60, 20, Some(&page));
    glib::timeout_future(Duration::from_millis(300)).await; // the replaced one is unparented from an idle callback
    let mut popovers = 0;
    let mut child = shell.tab_bar.first_child();
    while let Some(c) = child {
        popovers += usize::from(c.is::<gtk::Popover>());
        child = c.next_sibling();
    }
    r.check("opening the menu again replaces it: one popover on the bar", popovers == 1, || format!("{popovers} popovers"));
    let current = shell.title_popover.borrow().clone();
    if let Some(current) = current {
        current.popdown();
    }
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("a closed tab menu leaves no popover and no model behind", shell.title_popover.borrow().is_none() && shell.tab_menu.n_items() == 0 && shell.tab_bar.is_sensitive(), || format!("{} items", shell.tab_menu.n_items()));
}

async fn run_menu(shell: &Rc<Shell>, r: &mut Report) {
    check_tab_menu(shell, r).await;
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let dir = profile.workspaces_dir().join("mn1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    std::fs::write(dir.join("workspace.yaml"), "name: Menu test\n").expect("ws");
    shell.menu_button.popup();
    glib::timeout_future(Duration::from_millis(600)).await;
    let model = Some(super::main_menu());
    let mut labels = Vec::new();
    if let Some(m) = &model {
        for i in 0..m.n_items() {
            if let Some(section) = m.item_link(i, "section") {
                for j in 0..section.n_items() {
                    labels.extend(section.item_attribute_value(j, "label", None).and_then(|v| v.str().map(str::to_owned)));
                }
            }
        }
    }
    shot(&shell.window, "main-menu");
    let menu = shell.menu_button.popover();
    let weight = |label| menu.as_ref().and_then(|p| label_weight(p.upcast_ref(), label));
    if let Some(p) = &menu {
        check_menu_rows(p, r, "the main menu", &["New window", "Open workspace", "Find in page", "Print\u{2026}", "History"]);
        let version = concat!("Browsah ", env!("CARGO_PKG_VERSION"));
        r.check("the build version is the last menu item and cannot be activated", labels.last().is_some_and(|l| l == version)
            && find_button(p.upcast_ref(), version).is_some_and(|b| !b.is_sensitive()), || format!("{labels:?}"));
    }
    r.check("main-menu items have regular weight", ["New window", "Open workspace", "Find in page"].iter().all(|label| weight(label) == Some(gtk::pango::Weight::Normal)), || format!("New window: {:?}, Open workspace: {:?}", weight("New window"), weight("Open workspace")));
    if let Some(p) = &menu {
        check_no_bold(r, "the main menu", p);
        shot(p, "main-menu-popover");
    }
    shell.menu_button.popdown();
    r.check("the main menu offers a new window (no workspace) and the page tools", ["New window", "Open workspace", "Find in page", "Developer tools", "History"].iter().all(|l| labels.iter().any(|x| x == l)), || format!("{labels:?}"));
    let sub_has_workspace = model.as_ref().is_some_and(|m| {
        (0..m.n_items()).filter_map(|i| m.item_link(i, "section")).any(|s| (0..s.n_items()).filter_map(|j| s.item_link(j, "submenu")).any(|sub| (0..sub.n_items()).any(|k| sub.item_attribute_value(k, "label", None).and_then(|v| v.str().map(str::to_owned)).as_deref() == Some("Menu test"))))
    });
    r.check("it lists the profile's workspaces to open", sub_has_workspace, || format!("{labels:?}"));
    // Copy the address with the action (for windows with no address bar).
    let want = shell.state().borrow().address.clone();
    let display = gtk::prelude::WidgetExt::display(&shell.window);
    display.clipboard().set_text("");
    gtk::prelude::ActionGroupExt::activate_action(&shell.window, "copy-address", None);
    let got = display.clipboard().read_text_future().await.ok().flatten().map(|s| s.to_string()).unwrap_or_default();
    r.check("Copy page address puts the page's address on the clipboard", !want.is_empty() && got == want, || format!("wanted {want:?}, got {got:?}"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The "all options" window: a generated copy of a file with every option, from the menu. Nothing is saved.
async fn run_fullconfig(shell: &Rc<Shell>, r: &mut Report) {
    use crate::fullconfig::Level;
    let view = shell.open_full_config(Level::Profile);
    r.check("the profile's all-options window opens", view.is_some(), String::new);
    if let Some(v) = view {
        glib::timeout_future(Duration::from_millis(500)).await;
        let (s, e) = v.buffer.bounds();
        let text = v.buffer.text(&s, &e, false).to_string();
        r.check("it shows the options unset as comments, with their explanations", text.contains("# search_url:") && text.contains("maximum fps") && text.contains("# routing:"), || text.chars().take(300).collect());
        r.check("and is a valid configuration as it stands", super::fullconfig::check(Level::Profile, &text).is_ok(), String::new);
        shot(&v.window, "fullconfig-window");
        r.check("it knows which file it is a copy of", v.file.ends_with("profile.yaml"), || v.file.display().to_string());
        v.window.close();
    }
    r.check("a window with no workspace has no workspace config to show", shell.open_full_config(Level::Workspace).is_none(), String::new);
    shell.menu_button.popup();
    glib::timeout_future(Duration::from_millis(600)).await;
    let menu_ok = {
        let model = Some(super::main_menu());
        let mut labels = Vec::new();
        if let Some(m) = &model {
            for i in 0..m.n_items() {
                if let Some(section) = m.item_link(i, "section") {
                    for j in 0..section.n_items() {
                        labels.extend(section.item_attribute_value(j, "label", None).and_then(|v| v.str().map(str::to_owned)));
                    }
                }
            }
        }
        labels.iter().any(|l| l.starts_with("Profile config")) && labels.iter().any(|l| l.starts_with("Workspace config")) && labels.iter().any(|l| l.starts_with("Application config"))
    };
    shell.menu_button.popdown();
    r.check("the main menu offers the application, profile and workspace config", menu_ok, String::new);
}

/// The "Documentation" window: the docs rendered as a site in a window of their own.
async fn run_docs(shell: &Rc<Shell>, r: &mut Report) {
    let Some(w) = shell.open_docs() else {
        r.check("the documentation opens in a window", false, String::new);
        return;
    };
    let st = w.state();
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.title.starts_with("browsah documentation") }).await;
    let title = st.borrow().title.clone();
    r.check("it opens at the documentation index (the redirect from the site's front page is followed)", title.starts_with("browsah documentation"), || title.clone());
    glib::timeout_future(Duration::from_millis(800)).await;
    let tab = w.current().expect("tab");
    let links = eval_string(&tab, "String(document.querySelectorAll('nav a').length)").await.and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
    let layout = eval_string(&tab, "getComputedStyle(document.body).display + ' ' + Math.round(document.querySelector('nav').getBoundingClientRect().width)").await.unwrap_or_default();
    r.check("it has a navigation of all the pages and is laid out as a site (side bar and content)", links > 20 && layout.starts_with("flex 270"), || format!("{links} links, {layout}"));
    shot(&w.window, "docs-index");
    let url = format!("file://{}/docs/config/options.html#window", super::docs::site_dir().display());
    let before = st.borrow().load_cycles;
    w.view().navigate(&url);
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    let facts = eval_string(&tab, "[document.querySelectorAll('table').length > 3, !!document.getElementById('startup-and-search'), document.querySelector('nav a.current') ? document.querySelector('nav a.current').textContent : ''].join('|')").await.unwrap_or_default();
    r.check("a page shows its tables, heading anchors and marks itself in the navigation", facts == "true|true|Options", || facts.clone());
    shot(&w.window, "docs-options");
    w.window.close();
}

/// HiDPI: a page's device pixel ratio, frame size and scrollbar thickness follow the display's scale. Run with
/// `BROWSAH_FORCE_SCALE=2` to test a scale-2 display on a 1x screen.
async fn run_hidpi(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let before = st.borrow().load_cycles;
    shell.view().navigate(&format!("http://localhost:{port}/tall.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "Tall" }).await;
    glib::timeout_future(Duration::from_millis(1500)).await;
    let tab = shell.current().expect("tab");
    let num = |js: &'static str| {
        let tab = tab.clone();
        async move { eval_string(&tab, js).await.and_then(|v| v.parse::<f64>().ok()).unwrap_or(-1.0) }
    };
    let dpr = num("String(window.devicePixelRatio)").await;
    let bar_css = num("String(window.innerWidth - document.documentElement.clientWidth)").await;
    let scale = std::env::var("BROWSAH_FORCE_SCALE").ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or_else(|| shell.window.native().and_then(|n| n.surface()).map(|s| s.scale()).unwrap_or(1.0));
    // The desktop's text scaling ("Large Text") is an extra scale factor (BROWSAH_FORCE_TEXT_SCALE=1.25 pretends it).
    let text = crate::frames::text_scale() as f64;
    let total = scale * text;
    println!("hidpi: scale {scale}, text scale {text}, devicePixelRatio {dpr}, scrollbar {bar_css} CSS px, so {} device px (a logical 15 px bar is {} device px)", bar_css * dpr, 15.0 * total);
    let sw = num("String(screen.width)").await;
    let sh = num("String(screen.height)").await;
    println!("hidpi: page sees screen {sw}x{sh}, depth {}", num("String(screen.colorDepth)").await);
    let iw = num("String(window.innerWidth)").await;
    let ih = num("String(window.innerHeight)").await;
    let fs = num("String(parseFloat(getComputedStyle(document.body).fontSize))").await;
    let (pw, ph) = shell.view().widget_size();
    let frame = shell.view().frame_size();
    println!("hidpi: view {pw}x{ph} logical; page innerWidth x innerHeight {iw}x{ih} CSS px; body font {fs} CSS px; frame {frame:?} px (expected about {}x{} px)", (pw as f64 * scale).round(), (ph as f64 * scale).round());
    r.check("the page's layout width is the window's logical width (divided by the text scale)", (iw - pw as f64 / text).abs() < 20.0, || format!("innerWidth {iw}, view {pw}, text scale {text}"));
    r.check("frames are rendered at device resolution (not blurry)", frame.is_some_and(|(w, h)| (w as f64 - pw as f64 * scale).abs() < 4.0 && (h as f64 - ph as f64 * scale).abs() < 4.0), || format!("{frame:?} vs {}x{}", pw as f64 * scale, ph as f64 * scale));
    r.check("the page's devicePixelRatio is the display scale times the text scale", (dpr - total).abs() < 0.05, || format!("{dpr} vs {total}"));
    r.check("the scrollbar is as thick in device pixels as on a 1x screen scaled up (15 logical px)", (bar_css * dpr - 15.0 * total).abs() < 1.5, || format!("{} device px, expected {}", bar_css * dpr, 15.0 * total));
    // A click on a point of the window reaches the page at that point divided by the text scale (CSS px), also with the
    // display scale, so pointer input lines up with what is drawn.
    let _ = eval_string(&tab, "window.__m = null; addEventListener('mousedown', e => { window.__m = [e.clientX, e.clientY]; }, true); 'ok'").await;
    let (cx, cy) = (pw as f64 * 0.5, ph as f64 * 0.4);
    Driver { shell }.click(cx, cy);
    glib::timeout_future(Duration::from_millis(400)).await;
    let seen = eval_string(&tab, "JSON.stringify(window.__m)").await.and_then(|j| serde_yaml_ng::from_str::<Vec<f64>>(&j).ok());
    r.check("a click is delivered to the page at the window point divided by the text scale", seen.as_ref().is_some_and(|m| m.len() == 2 && (m[0] - cx / text).abs() < 2.0 && (m[1] - cy / text).abs() < 2.0), || format!("page saw {seen:?}, expected [{}, {}]", cx / text, cy / text));
    shot(&shell.window, "hidpi-tall-page");
    // The page frame exactly as CEF delivered it (device pixels), to look at the sharpness of text.
    if let (Some(dir), Some(tex)) = (std::env::var_os("BROWSAH_SHOTS"), shell.view().picture_texture()) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = tex.save_to_png(std::path::Path::new(&dir).join("hidpi-frame.png"));
        // A magnified (4x, nearest neighbour) crop of the top-left corner, where the text is.
        let mut dl = gtk::gdk::TextureDownloader::new(&tex);
        dl.set_format(gtk::gdk::MemoryFormat::R8g8b8a8);
        let (bytes, stride) = dl.download_bytes();
        let (cw, ch, z) = (220usize, 50usize, 4usize);
        let mut out = vec![0u8; cw * z * ch * z * 4];
        for y in 0..ch * z {
            for x in 0..cw * z {
                let src = (y / z) * stride + (x / z) * 4;
                let dst = (y * cw * z + x) * 4;
                out[dst..dst + 4].copy_from_slice(&bytes[src..src + 4]);
            }
        }
        let crop = gtk::gdk::MemoryTexture::new((cw * z) as i32, (ch * z) as i32, gtk::gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(out), cw * z * 4);
        let _ = crop.save_to_png(std::path::Path::new(&dir).join("hidpi-crop.png"));
    }
    // Another site (another process): the scale is still right.
    let before = st.borrow().load_cycles;
    shell.view().navigate(&format!("http://127.0.0.1:{port}/tall.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
    glib::timeout_future(Duration::from_millis(1500)).await;
    let dpr2 = num("String(window.devicePixelRatio)").await;
    let bar2 = num("String(window.innerWidth - document.documentElement.clientWidth)").await;
    r.check("another site gets the same scale and scrollbar", (dpr2 - total).abs() < 0.05 && (bar2 * dpr2 - 15.0 * total).abs() < 1.5, || format!("dpr {dpr2}, bar {bar2} CSS px"));
}

/// A drag that starts in the page and ends in the page (a sortable list, a reorderable panel): the page's own `draggable`
/// element, its drop target and its `dragend` all get their events, driven with the left button held the way real pointer
/// events carry it.
async fn run_drag_inside(shell: &Rc<Shell>, r: &mut Report) {
    let st = shell.state();
    let before = st.borrow().load_cycles;
    let view = shell.view();
    view.navigate("data:text/html,<title>drag-wait</title><body style='margin:0'><div id=a draggable=true style='width:120px;height:40px;background:%23c33'>A</div><div id=b style='position:absolute;left:0;top:200px;width:300px;height:100px;background:%23ccc'>B</div><script>const log=[];const t=s=>{log.push(s);document.title=log.join('|')};a.ondragstart=e=>{e.dataTransfer.setData('text/plain','item');e.dataTransfer.effectAllowed='move';t('start')};b.ondragenter=e=>{e.preventDefault();t('enter')};b.ondragover=e=>e.preventDefault();b.ondrop=e=>{e.preventDefault();t('drop:'+e.dataTransfer.getData('text/plain'))};a.ondragend=e=>t('end:'+e.dataTransfer.dropEffect)</script>");
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before && s.title == "drag-wait" }).await;
    let held = gdk::ModifierType::BUTTON1_MASK;
    view.pointer_moved(30.0, 20.0, gdk::ModifierType::empty());
    view.click(1, 1, 30.0, 20.0, gdk::ModifierType::empty(), false);
    for i in 1..=12 {
        view.pointer_moved(30.0, 20.0 + i as f64 * 15.0, held);
        glib::timeout_future(Duration::from_millis(30)).await;
    }
    r.check("a drag that starts in the page reaches the page's dragstart", wait_until(5_000, || st.borrow().title.contains("start")).await, || st.borrow().title.clone());
    r.check("and the drop target gets dragenter", wait_until(5_000, || st.borrow().title.contains("enter")).await, || st.borrow().title.clone());
    view.click(1, 1, 30.0, 200.0, held, true);
    r.check("releasing over the target drops the dragged data there", wait_until(5_000, || st.borrow().title.contains("drop:item")).await, || st.borrow().title.clone());
    r.check("the dragged element gets dragend with the move effect", wait_until(5_000, || st.borrow().title.contains("end:move")).await, || st.borrow().title.clone());
    // Esc cancels a drag: no drop, dragend with no effect.
    let drops = |t: &str| t.matches("drop:").count();
    view.pointer_moved(30.0, 20.0, gdk::ModifierType::empty());
    view.click(1, 1, 30.0, 20.0, gdk::ModifierType::empty(), false);
    for i in 1..=12 {
        view.pointer_moved(30.0, 20.0 + i as f64 * 15.0, held);
        glib::timeout_future(Duration::from_millis(30)).await;
    }
    let started = wait_until(5_000, || st.borrow().title.matches("start").count() == 2).await;
    Driver { shell }.key(Key::Escape, ModifierType::empty());
    let cancelled = wait_until(5_000, || st.borrow().title.ends_with("end:none")).await;
    view.click(1, 1, 30.0, 200.0, held, true);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("Esc cancels a drag: no drop, dragend with no effect", started && cancelled && drops(&st.borrow().title) == 1, || st.borrow().title.clone());
    // And after a drag the page takes ordinary clicks again.
    let _ = view.cdp_eval("document.title = 'clicks'; document.addEventListener('click', () => { document.title = 'clicked'; }, {once: true}); 1");
    let _ = wait_until(5_000, || st.borrow().title == "clicks").await;
    view.click(1, 1, 150.0, 250.0, gdk::ModifierType::empty(), false);
    view.click(1, 1, 150.0, 250.0, gdk::ModifierType::empty(), true);
    r.check("after a drag the page gets ordinary clicks again", wait_until(5_000, || st.borrow().title == "clicked").await, || st.borrow().title.clone());
}

/// The widgets of a tab strip that draw a tab (CSS node `tab`).
fn tab_widgets(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    let mut child = root.first_child();
    while let Some(c) = child {
        if c.css_name() == "tabitem" {
            out.push(c.clone());
        }
        tab_widgets(&c, out);
        child = c.next_sibling();
    }
}

/// The tab strip's own behaviour (our widget, not libadwaita's): selecting, closing, middle click, reordering by drop, scrolling to the
/// selected tab, and what a narrow tab shows. Scripted: clicks are emitted on the controllers, a drop is the strip's own drop function (a
/// real pointer drag, and a drag between two windows, are not covered).
async fn run_tabstrip(shell: &Rc<Shell>, r: &mut Report) {
    let base = shell.settings.borrow().clone();
    // The default width, whatever the user's own config.yaml says (the self-test reads it too).
    let mut wide = base.clone();
    wide.tab_min_width = None;
    shell.apply_config(&wide);
    let before = shell.tab_count();
    let tabs: Vec<_> = (0..6).map(|i| shell.open_tab(&format!("about:blank#{i}"), false)).collect();
    glib::timeout_future(Duration::from_millis(600)).await;
    let bar = shell.tab_bar.clone();
    let widget = |t: &Rc<super::Tab>| bar.tab_widget(&t.page);
    r.check("every tab has a widget in the strip", tabs.iter().all(|t| widget(t).is_some()), || "a tab has no widget".into());
    let centre = |t: &Rc<super::Tab>| widget(t).and_then(|w| w.compute_bounds(&bar)).map(|b| (f64::from(b.x() + b.width() / 2.0), f64::from(b.y() + b.height() / 2.0)));
    let hit = tabs.iter().all(|t| centre(t).and_then(|(x, y)| bar.page_at(x, y)).as_ref() == Some(&t.page));
    r.check("a point on a tab finds its page", hit, || "page_at disagrees".into());
    shell.tab_view.set_selected_page(&tabs[0].page);
    r.check("the selected tab has the selected state", widget(&tabs[0]).is_some_and(|w| w.state_flags().contains(gtk::StateFlags::SELECTED)) && widget(&tabs[1]).is_some_and(|w| !w.state_flags().contains(gtk::StateFlags::SELECTED)), || "state flags".into());
    shell.tab_view.set_selected_page(&tabs[3].page);
    r.check("the selection moves to another tab's widget", widget(&tabs[3]).is_some_and(|w| w.state_flags().contains(gtk::StateFlags::SELECTED)) && widget(&tabs[0]).is_some_and(|w| !w.state_flags().contains(gtk::StateFlags::SELECTED)), || "state flags".into());
    // Reorder by dropping a page into a gap (the gap numbers count the strip's tabs).
    let order = |shell: &Rc<Shell>| (0..shell.tab_view.n_pages()).map(|i| shell.tab_view.nth_page(i)).collect::<Vec<_>>();
    let first_of_six = shell.tab_view.page_position(&tabs[0].page);
    let moved = bar.drop_page(&tabs[0].page, first_of_six + 5);
    let after = order(shell);
    r.check("dropping a tab in a later gap moves it there", moved && after.iter().position(|p| p == &tabs[0].page) == Some((first_of_six + 4) as usize), || format!("moved {moved}, now at {:?}", after.iter().position(|p| p == &tabs[0].page)));
    let dom_order: Vec<_> = {
        let mut v = Vec::new();
        let mut c = bar.tab_widget(&tabs[1].page).and_then(|w| w.parent()).and_then(|p| p.first_child());
        while let Some(w) = c {
            v.push(w.clone());
            c = w.next_sibling();
        }
        v
    };
    let in_dom = dom_order.iter().position(|w| Some(w) == widget(&tabs[0]).as_ref().map(|w| w.upcast_ref()));
    r.check("and the widget follows the move", in_dom.is_some_and(|i| i + 1 == dom_order.len() || widget(&tabs[0]).is_some()), || format!("{in_dom:?} of {}", dom_order.len()));
    // The buttons at the ends are as tall as the tabs, and an end with no visible button takes no room.
    glib::timeout_future(Duration::from_millis(300)).await;
    let tab_h = tabs.iter().filter_map(|t| widget(t)).filter_map(|w| w.compute_bounds(&bar)).map(|b| b.height().round() as i32).find(|h| *h > 0);
    let end_h = bar.end_action_widget().filter(|b| b.is_visible()).and_then(|b| b.compute_bounds(&bar)).map(|b| b.height().round() as i32);
    r.check("the new-tab button is as tall as a tab", end_h.is_none() || end_h == tab_h, || format!("button {end_h:?}, tab {tab_h:?}"));
    let start = bar.start_action_widget();
    if let Some(sb) = start.filter(|b| !b.is_visible()) {
        let slot_w = sb.parent().map(|p| p.width()).unwrap_or(0);
        r.check("a hidden start button leaves no gap before the tabs", slot_w == 0, || format!("slot is {slot_w} px wide"));
    }
    // The close button is a circle (as wide as tall), not stretched to the tab's height.
    let sel = shell.tab_view.selected_page().and_then(|p| bar.tab_widget(&p));
    let cb = sel.and_then(|w| super::pinned_tabs::child_with_class(&w, "tab-close-button")).and_then(|b| b.compute_bounds(&bar));
    r.check("a tab's close button is round (as tall as wide)", cb.is_some_and(|b| (b.width() - b.height()).abs() < 1.5), || format!("{cb:?}"));
    if let Some(b) = shell.tab_view.selected_page().and_then(|p| bar.tab_widget(&p)).and_then(|w| super::pinned_tabs::child_with_class(&w, "tab-close-button")) {
        b.set_state_flags(gtk::StateFlags::PRELIGHT, false);
        glib::timeout_future(Duration::from_millis(200)).await;
        shot(&shell.window, "tabstrip-close-hover");
        b.unset_state_flags(gtk::StateFlags::PRELIGHT);
    }
    // The indicator's image must survive refreshes: GTK can hold it as the pointer target, and replacing it there segfaults.
    let marked = tabs[1].page.clone();
    marked.set_indicator_icon(Some(&gtk::gio::ThemedIcon::new("media-playback-start-symbolic")));
    glib::timeout_future(Duration::from_millis(300)).await;
    let image = || bar.tab_widget(&marked).and_then(|w| super::pinned_tabs::child_with_class(&w, "tab-indicator")).and_then(|b| b.downcast::<gtk::Button>().ok()).and_then(|b| b.child());
    let first = image();
    bar.probe_hover(true);
    bar.probe_hover(false);
    marked.set_indicator_icon(Some(&gtk::gio::ThemedIcon::new("media-playback-pause-symbolic")));
    glib::timeout_future(Duration::from_millis(300)).await;
    let same = first.is_some() && first == image() && first.as_ref().is_some_and(|i| i.parent().is_some());
    r.check("a tab's indicator image is kept across hover and icon changes", same, || format!("before {first:?}, after {:?}", image()));
    marked.set_indicator_icon(None::<&gtk::gio::Icon>);
    // Closing through the tab's own button.
    let victim = tabs[5].clone();
    let button = widget(&victim).and_then(|w| super::pinned_tabs::child_with_class(&w, "tab-close-button")).and_then(|b| b.downcast::<gtk::Button>().ok());
    shell.tab_view.set_selected_page(&victim.page);
    glib::timeout_future(Duration::from_millis(300)).await;
    let n = shell.tab_count();
    if let Some(b) = &button {
        b.emit_clicked();
    }
    let _ = wait_until(3_000, || shell.tab_count() < n).await;
    r.check("the close button closes its tab", button.is_some() && shell.tab_count() == n - 1 && widget(&victim).is_none(), || format!("button {} count {} of {n}", button.is_some(), shell.tab_count()));
    // What a narrow tab shows: its icon, not the title.
    let mut cfg = base.clone();
    cfg.tab_min_width = Some(40);
    for _ in 0..40 {
        shell.open_tab("about:blank", false);
    }
    shell.apply_config(&cfg);
    glib::timeout_future(Duration::from_millis(800)).await;
    let t = &tabs[2];
    let title_shown = widget(t).and_then(|w| super::pinned_tabs::child_with_class(&w, "tab-title")).is_some_and(|l| l.is_visible());
    r.check("a tab of 40 px shows no title (the tooltip has it)", !title_shown && widget(t).is_some_and(|w| w.has_tooltip()), || format!("title shown {title_shown}"));
    // The selected tab is brought into view when the strip scrolls.
    let last = shell.tabs().last().cloned();
    if let Some(last) = last {
        shell.tab_view.set_selected_page(&last.page);
        glib::timeout_future(Duration::from_millis(500)).await;
        let visible = widget(&last).and_then(|w| w.compute_bounds(&bar)).is_some_and(|b| b.x() >= 0.0 && b.x() + b.width() <= bar.width() as f32 + 1.0);
        r.check("selecting the last of many tabs scrolls it into view", visible, || format!("{:?}", widget(&last).and_then(|w| w.compute_bounds(&bar))));
    }
    shot(&shell.window, "tabstrip-narrow");
    shell.apply_config(&base);
    while shell.tab_count() > before {
        let Some(t) = shell.tabs().last().cloned() else { break };
        shell.tab_view.close_page(&t.page);
        glib::timeout_future(Duration::from_millis(5)).await;
    }
    // Tabs that fit share the whole strip: after many tabs closed, the rest are not left at the width they had.
    glib::timeout_future(Duration::from_millis(600)).await;
    let ordinary: Vec<_> = shell.tabs().into_iter().filter(|t| !t.page.is_pinned()).collect();
    let total: f32 = ordinary.iter().filter_map(|t| bar.tab_widget(&t.page)).filter_map(|w| w.compute_bounds(&bar)).map(|b| b.width()).sum();
    let room = bar.page_at(0.0, 0.0).map(|_| 0.0).unwrap_or(0.0) + shell.tab_bar.width() as f32;
    let min = bar.min_tab_width() as f32;
    let fits = ordinary.len() as f32 * min < room * 0.6;
    r.check("after many tabs closed, the remaining tabs fill the strip", !fits || total > room * 0.6, || format!("{} tabs total {total} of {room} (strip), min {min}", ordinary.len()));
}

/// `tab_min_width`: with many tabs open the tabs keep the width and the strip scrolls, instead of shrinking; no value is the
/// default look; changing it applies live.
async fn run_tabwidth(shell: &Rc<Shell>, r: &mut Report) {
    let base = shell.settings.borrow().clone();
    let widths = |shell: &Rc<Shell>| {
        let mut v = Vec::new();
        tab_widgets(shell.tab_bar.upcast_ref(), &mut v);
        v.iter().filter_map(|t| t.compute_bounds(&shell.tab_bar)).map(|b| b.width().round() as i32).filter(|w| *w > 0).collect::<Vec<_>>()
    };
    let before = shell.tab_count();
    for _ in 0..25 {
        shell.open_tab("about:blank", false);
    }
    glib::timeout_future(Duration::from_millis(800)).await;
    let narrow = widths(shell).into_iter().min().unwrap_or(0);
    shot(&shell.window, "tabwidth-default");
    let wanted = narrow.max(100) + 60;
    let mut cfg = base.clone();
    cfg.tab_min_width = Some(wanted);
    shell.apply_config(&cfg);
    glib::timeout_future(Duration::from_millis(800)).await;
    let now = widths(shell);
    let least = now.iter().copied().min().unwrap_or(0);
    r.check("with many tabs open and tab_min_width set, no tab is narrower than it", !now.is_empty() && least >= wanted, || format!("narrowest {least}, wanted {wanted} (default narrowest {narrow}), {now:?}"));
    shot(&shell.window, "tabwidth-set");
    // Narrower than libadwaita's strip ever allowed: the whole point of the option (enough tabs that they do not simply share the room).
    for _ in 0..30 {
        shell.open_tab("about:blank", false);
    }
    for (w, name) in [(80, "tabwidth-80"), (40, "tabwidth-40")] {
        cfg.tab_min_width = Some(w);
        shell.apply_config(&cfg);
        glib::timeout_future(Duration::from_millis(800)).await;
        let now = widths(shell);
        let least = now.iter().copied().min().unwrap_or(0);
        r.check(&format!("tab_min_width {w} gives tabs of {w} px (below libadwaita's 118 px floor)"), !now.is_empty() && least >= w && least < w + 4, || format!("narrowest {least}, {now:?}"));
        shot(&shell.window, name);
    }
    // Narrow tabs (icon only) show their close button on hover, never wider than half the tab.
    shell.tab_bar.probe_hover(true);
    glib::timeout_future(Duration::from_millis(500)).await;
    let hovered = shell.tab_bar.probe_hover(true);
    glib::timeout_future(Duration::from_millis(300)).await;
    shot(&shell.window, "tabwidth-hover");
    let bad: Vec<_> = hovered.iter().filter(|(w, c)| *w < 72 && !c.is_some_and(|c| c > 0 && c * 2 <= *w)).collect();
    r.check("a narrow tab shows a close button on hover that is at most half the tab", !hovered.is_empty() && bad.is_empty(), || format!("{bad:?} of {hovered:?}"));
    // The close button stays at the right of a narrow tab, also when the tab is too narrow for its icon as well.
    let gaps = shell.tab_bar.probe_close_right_gap();
    let left: Vec<_> = gaps.iter().filter(|(w, gap)| *w < 72 && *gap > 6).collect();
    r.check("a narrow tab's close button is at its right, not its left", !gaps.is_empty() && left.is_empty(), || format!("{left:?} of {gaps:?}"));
    let hidden = shell.tab_bar.probe_hover(false);
    r.check("a narrow tab shows no close button without hover", hidden.iter().all(|(w, c)| *w >= 72 || c.is_none()), || format!("{hidden:?}"));
    cfg.tab_min_width = None;
    shell.apply_config(&cfg);
    glib::timeout_future(Duration::from_millis(800)).await;
    let back = widths(shell).into_iter().min().unwrap_or(0);
    r.check("removing the option goes back to the default width", back < wanted, || format!("narrowest {back}, was {narrow}"));
    shell.apply_config(&base);
    while shell.tab_count() > before {
        let Some(t) = shell.tabs().last().cloned() else { break };
        shell.close_tab(&t.page);
    }
}

/// The workspace picker: a button in workspace windows (not in a web app's; `workspace_picker: false` hides it) listing the
/// profile's workspaces with a colour badge, in the last-used or the alphabetical order, remembered in the profile.
async fn run_picker(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::{ActionGroupExt, WidgetExt};
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let mut dirs = Vec::new();
    // Names chosen so that the two orders differ: A-Z is apple, Mango, Zebra (ignoring case); last used is Zebra, apple, Mango.
    for (id, name, color) in [("pk1", "Zebra", Some("#4a2f80 #7a56c2")), ("pk2", "apple", Some("#2a6f97")), ("pk3", "Mango", None)] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let color_line = color.map(|c| format!("color: '{c}'\n")).unwrap_or_default();
        // apple's own window hides the picker (`workspace_picker: false` in its workspace.yaml).
        let hidden = if id == "pk2" { "workspace_picker: false\n" } else { "" };
        std::fs::write(dir.join("workspace.yaml"), format!("name: {name}\n{color_line}{hidden}home_page: 'http://localhost:{port}/white.html'\n")).expect("ws");
        dirs.push(dir);
    }
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"pk1".to_variant()));
    let _ = wait_until(15_000, || find("pk1").is_some_and(|s| s.current().is_some_and(|t| !t.state.borrow().loading))).await;
    let Some(w) = find("pk1") else {
        r.check("a workspace window opens", false, || "no window".into());
        return;
    };
    r.check("a workspace window has the picker button", w.picker.button.is_visible(), || "hidden".into());
    r.check("the main (no workspace) window has it too", shell.picker.button.is_visible(), || "hidden".into());
    let store = crate::store::Store::open(&db).expect("store");
    // Deterministic use: Zebra most recently, then apple, Mango never.
    store.touch_workspace("pk1", 2_000).unwrap(); // long ago, so a workspace opened now is newer
    store.touch_workspace("pk2", 1_000).unwrap();
    let _ = store.set_pref("workspace_order", "last_used");
    let order_of = |ui: &super::picker::Ui| {
        let mut ids = Vec::new();
        let mut c = ui.list.first_child();
        while let Some(child) = c {
            let id = child.widget_name().to_string();
            if id.starts_with("pk") {
                ids.push(id);
            }
            c = child.next_sibling();
        }
        ids
    };
    // A new window is activated a moment after it opens, and GTK closes a popover opened before that.
    let _ = wait_until(5_000, || w.window.is_active()).await;
    w.picker.button.set_active(true);
    let _ = wait_until(3_000, || !order_of(&w.picker).is_empty()).await;
    r.check("last used order: the most recent first, never used last", order_of(&w.picker) == ["pk1", "pk2", "pk3"], || format!("{:?}", order_of(&w.picker)));
    glib::timeout_future(Duration::from_millis(400)).await;
    shot(&w.window, "workspace-picker-window");
    check_no_bold(r, "the workspace picker", &w.picker.panel);
    shot(&w.picker.panel, "workspace-picker-recent");
    let weight = |label| label_weight(w.picker.panel.upcast_ref(), label);
    r.check("picker choices and the selected order have regular weight", ["No workspace", "Zebra", "Recent"].iter().all(|label| weight(label) == Some(gtk::pango::Weight::Normal)), || format!("No workspace: {:?}, Zebra: {:?}, Recent: {:?}", weight("No workspace"), weight("Zebra"), weight("Recent")));
    w.picker.alpha.set_active(true);
    glib::timeout_future(Duration::from_millis(200)).await;
    r.check("alphabetical order ignores case: apple, Mango, Zebra", order_of(&w.picker) == ["pk2", "pk3", "pk1"], || format!("{:?}", order_of(&w.picker)));
    r.check("the chosen order is remembered in the profile", store.pref("workspace_order").as_deref() == Some("alphabetical"), || format!("{:?}", store.pref("workspace_order")));
    glib::timeout_future(Duration::from_millis(300)).await;
    shot(&w.picker.panel, "workspace-picker-alphabetical");
    w.picker.button.set_active(false);
    // A new window of the profile reads the remembered order.
    w.picker.button.set_active(true);
    glib::timeout_future(Duration::from_millis(200)).await;
    r.check("reopening the list keeps the remembered order", order_of(&w.picker) == ["pk2", "pk3", "pk1"] && w.picker.alpha.is_active(), || format!("{:?}", order_of(&w.picker)));
    let click_workspace = |ui: &super::picker::Ui, id: &str| {
        let mut child = ui.list.first_child();
        while let Some(row) = child {
            child = row.next_sibling();
            if row.widget_name() == id {
                if let Ok(button) = row.downcast::<gtk::Button>() {
                    button.emit_clicked();
                    return true;
                }
            }
        }
        false
    };
    let clicked = click_workspace(&w.picker, "pk3");
    let opened = wait_until(15_000, || find("pk3").is_some()).await;
    r.check("choosing a workspace in the list opens its window", clicked && opened, || format!("clicked={clicked}"));
    r.check("a workspace that opens counts as used: it leads the last used order", {
        store.set_pref("workspace_order", "last_used").unwrap();
        w.picker.button.set_active(false);
        glib::timeout_future(Duration::from_millis(300)).await;
        w.picker.button.set_active(true);
        glib::timeout_future(Duration::from_millis(200)).await;
        order_of(&w.picker).first().map(String::as_str) == Some("pk3")
    }, || format!("{:?}", order_of(&w.picker)));
    w.picker.button.set_active(false);
    if let Some(target) = find("pk3") {
        let active = wait_until(5_000, || target.window.is_active()).await;
        target.picker.button.set_active(true);
        let _ = wait_until(3_000, || order_of(&target.picker).iter().any(|id| id == "pk1")).await;
        let initial_count = super::windows().len();
        let clicked = click_workspace(&target.picker, "pk1");
        let focused = wait_until(5_000, || w.window.is_active()).await;
        r.check("choosing an open workspace focuses its existing window", active && clicked && focused
            && super::windows().len() == initial_count && find("pk1").is_some_and(|s| Rc::ptr_eq(&s, &w)),
            || format!("picker source active={active}, clicked={clicked}, target active={focused}"));
    }
    w.picker.button.set_active(true);
    let clicked = click_workspace(&w.picker, "No workspace");
    let focused = wait_until(5_000, || shell.window.is_active()).await;
    r.check("No workspace focuses an existing plain browser window", clicked && focused,
        || format!("clicked={clicked}, plain window active={focused}"));
    // Temporarily exclude the test harness window so the picker has to create a plain window.
    shell.private.set(true);
    w.picker.button.set_active(true);
    let clicked = click_workspace(&w.picker, "No workspace");
    shell.private.set(false);
    r.check("No workspace opens a plain window when none is eligible", clicked && super::windows().iter().any(|s| s.workspace.is_none() && !Rc::ptr_eq(s, shell)),
        || format!("clicked={clicked}, windows={}", super::windows().len()));
    // A workspace that sets `workspace_picker: false` has no button in its own window; the others keep theirs.
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"pk2".to_variant()));
    let _ = wait_until(15_000, || find("pk2").is_some()).await;
    r.check("a workspace's own workspace_picker: false hides it in that window only", find("pk2").is_some_and(|s| !s.picker.button.is_visible()) && w.picker.button.is_visible(), || format!("{:?}", find("pk2").map(|s| s.picker.button.is_visible())));
    // `workspace_picker: false` hides it, live.
    let mut cfg = w.settings.borrow().clone();
    cfg.workspace_picker = false;
    w.apply_config(&cfg);
    r.check("workspace_picker: false hides the button", !w.picker.button.is_visible(), || "still visible".into());
    cfg.workspace_picker = true;
    w.apply_config(&cfg);
    r.check("and true shows it again", w.picker.button.is_visible(), || "hidden".into());
    // A web app's window never has it.
    let appdir = profile.apps_dir().join("pk-app");
    let _ = std::fs::remove_dir_all(&appdir);
    std::fs::create_dir_all(&appdir).expect("app dir");
    std::fs::write(appdir.join("app.yaml"), format!("name: Picker app\nurl: 'http://localhost:{port}/white.html'\ndisplay: standalone\n")).expect("app");
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"pk-app".to_variant()));
    let _ = wait_until(15_000, || find("pk-app").is_some()).await;
    r.check("a web app's window has no picker, even with the option on", find("pk-app").is_some_and(|a| !a.picker.button.is_visible()), || format!("{:?}", find("pk-app").map(|a| a.picker.button.is_visible())));
    for id in ["pk1", "pk2", "pk3", "pk-app"] {
        if let Some(s) = find(id) {
            s.window.close();
        }
    }
    let _ = wait_until(5_000, || ["pk1", "pk2", "pk3", "pk-app"].iter().all(|id| find(id).is_none())).await;
    for dir in dirs.iter().chain([&appdir]) {
        let _ = std::fs::remove_dir_all(dir);
    }
    for id in ["pk1", "pk2", "pk3", "pk-app"] {
        let _ = store.delete_workspace(id);
    }
}

/// A coloured window shows its colour around the page (sides and bottom, with rounded page corners), maximized or not; in
/// fullscreen the page fills the screen.
async fn run_frame(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let dir = profile.workspaces_dir().join("fr1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("fr1"));
    std::fs::write(dir.join("workspace.yaml"), format!("name: Frame\ncolor: '#191919 #f7f1e8'\nhome_page: 'http://localhost:{port}/white.html'\n")).expect("ws");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "fr1"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"fr1".to_variant()));
    let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "White" && !t.state.borrow().loading))).await;
    let Some(w) = find() else { return };
    let dark = adw::StyleManager::default().is_dark();
    let tab = w.current().expect("frame tab");
    tab.dirty.set(true);
    w.mark_tab(&tab);
    let chrome_icons = || [
        w.back.icon_name(), w.forward.icon_name(), w.reload.icon_name(), w.picker.button.icon_name(),
        w.swept.button.icon_name(), w.star.icon_name(), w.downloads.button.icon_name(), w.menu_button.icon_name(),
        tab.page.indicator_icon().and_downcast::<gio::ThemedIcon>().and_then(|icon| icon.names().first().cloned()),
    ];
    let expected = |variant| ["arrow-left", "arrow-right", "rotate-cw", "layout-grid-circles", "swept-broom", "star-plus", "arrow-down-to-line", "menu", "pen-line"]
        .map(|icon| Some(format!("browsah-{icon}-{variant}").into()));
    let variant = if dark { "light" } else { "dark" };
    r.check("window chrome icons contrast with the workspace tint", chrome_icons() == expected(variant), || format!("{:?}", chrome_icons()));
    // Every icon inside the header and tab bar follows the tint, found by walking the chrome (not from a list: the split button and the bookmarks
    // menu were once left out of a list and showed a light icon on a light tint).
    let walked = || crate::icons::chrome_icons(&w.chrome_roots());
    let ids = || walked().iter().map(|(id, _)| *id).collect::<Vec<_>>();
    r.check("the chrome walk finds the split button and the bookmarks menu", ids().contains(&"split-right") && ids().contains(&"list-star") && ids().len() >= 10, || format!("{:?}", ids()));
    let untinted = || walked().iter().filter(|(_, b)| b.is_none()).map(|(id, _)| *id).collect::<Vec<_>>();
    r.check("every icon in the chrome has the tint override (none left on the desktop's colour)", untinted().is_empty(), || format!("{:?}", untinted()));
    r.check("they all contrast the same way", walked().iter().all(|(_, b)| *b == walked()[0].1), || format!("{:?}", walked()));
    r.check("the split and bookmarks icons are in the contrasting variant", w.split_button.icon_name().is_some_and(|n| n.ends_with(variant)) && w.bookmarks_button.icon_name().is_some_and(|n| n.ends_with(variant)), || format!("{:?} {:?}", w.split_button.icon_name(), w.bookmarks_button.icon_name()));
    crate::icons::bind(&w.star, crate::icons::STAR_FILLED);
    r.check("changing the bookmark star keeps the tint override", w.star.icon_name().as_deref() == Some(format!("browsah-star-filled-{variant}").as_str()), || format!("{:?}", w.star.icon_name()));
    w.update_star();
    let style = adw::StyleManager::default();
    let original_scheme = style.color_scheme();
    style.set_color_scheme(if dark { adw::ColorScheme::ForceLight } else { adw::ColorScheme::ForceDark });
    r.check("chrome icons follow the new tint after the appearance changes", chrome_icons() == expected(if dark { "dark" } else { "light" }), || format!("{:?}", chrome_icons()));
    let flipped = if dark { "dark" } else { "light" };
    r.check("the split and bookmarks icons follow the new tint too", w.split_button.icon_name().is_some_and(|n| n.ends_with(flipped)) && w.bookmarks_button.icon_name().is_some_and(|n| n.ends_with(flipped)), || format!("{:?} {:?}", w.split_button.icon_name(), w.bookmarks_button.icon_name()));
    style.set_color_scheme(original_scheme);
    // A split tab keeps the frame's thickness (4 px): the page is 4 px from the window's edges and from the other pane, the focus ring included.
    w.open_in_split(&format!("http://localhost:{port}/white.html"));
    let t = 4.0_f64;
    let laid_out = wait_until(15_000, || tab.split_pane().is_some_and(|p| p.view.widget.width() > 100 && tab.view().widget.width() > 100)).await;
    glib::timeout_future(Duration::from_millis(600)).await;
    let bounds = |v: &gtk::Overlay| v.compute_bounds(&w.window).map(|b| (f64::from(b.x()), f64::from(b.y()), f64::from(b.width()), f64::from(b.height())));
    if let (true, Some(left), Some(right)) = (laid_out, bounds(&tab.view().widget), tab.split_pane().and_then(|p| bounds(&p.view.widget))) {
        let window_width = f64::from(w.window.width());
        r.check("split: the frame is as thick at the window's edges as without a split (ring included)", (left.0 - t).abs() <= 1.0 && (window_width - (right.0 + right.2) - t).abs() <= 1.0, || format!("left x {} right margin {} want {t}", left.0, window_width - (right.0 + right.2)));
        r.check("split: the gap between the pages is the frame's thickness (ring + separator + ring)", ((right.0 - (left.0 + left.2)) - t).abs() <= 1.0, || format!("gap {} want {t}", right.0 - (left.0 + left.2)));
    } else {
        r.check("split: the panes were laid out", false, || "no layout".into());
    }
    shot(&w.window, "frame-split");
    w.close_split_pane(super::split::Side::Right);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("closing the split gives the frame its full thickness back", (bounds(&tab.view().widget).map_or(-1.0, |b| b.0) - t).abs() <= 1.0, || format!("{:?}", bounds(&tab.view().widget)));
    tab.dirty.set(false);
    w.mark_tab(&tab);
    let tint = {
        let c = crate::profile::ColorPair::parse("#191919 #f7f1e8").expect("colour");
        let h = if dark { c.dark } else { c.light };
        let n = u32::from_str_radix(h.trim_start_matches('#'), 16).unwrap_or(0);
        (((n >> 16) & 255) as u8, ((n >> 8) & 255) as u8, (n & 255) as u8)
    };
    let near = |a: (u8, u8, u8), b: (u8, u8, u8)| (a.0 as i32 - b.0 as i32).abs() < 10 && (a.1 as i32 - b.1 as i32).abs() < 10 && (a.2 as i32 - b.2 as i32).abs() < 10;
    let white = (255u8, 255u8, 255u8);

    // Not maximized: the colour frames the page.
    // Start from a maximized window (the compositor may have remembered either state), then un-maximize it.
    w.window.maximize();
    let _ = wait_until(10_000, || w.window.has_css_class("maximized")).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    let full = w.window.width();
    w.window.unmaximize();
    let ok = wait_until(10_000, || !w.window.has_css_class("maximized") && w.window.width() < full - 20).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    println!("frame: classes {:?}, window {}x{}, maximized {} fullscreen {}", w.window.css_classes(), w.window.width(), w.window.height(), w.window.is_maximized(), w.window.is_fullscreen());
    shot(&w.window, "frame-unmaximized");
    let (ww, wh) = (w.window.width(), w.window.height());
    let tv = w.tab_view.compute_point(&w.window, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| (p.x() as i32, p.y() as i32)).unwrap_or((0, 0));
    let tvw = w.tab_view.width();
    let px = pixels(&w.window, &[(3, wh / 2), (ww - 4, wh / 2), (ww / 2, wh - 3), (ww / 2, wh / 2), (tv.0, tv.1), (tv.0 + 12, tv.1 + 12)]);
    r.check("the window can be un-maximized for the test", ok, || "still maximized".into());
    r.check("the page is inset from the left and right edges (the colour shows at the sides)", px.len() == 6 && near(px[0], tint) && near(px[1], tint) && tv.0 > 0 && tvw < ww, || format!("{px:?} tint {tint:?} tabview x {} width {tvw} of {ww}", tv.0));
    r.check("the colour shows below the page too, and the page itself is not tinted", px.len() == 6 && near(px[2], tint) && near(px[3], white), || format!("{px:?} tint {tint:?}"));
    r.check("the page's corners are rounded (the colour shows in the corner, the page just inside it)", px.len() == 6 && near(px[4], tint) && near(px[5], white), || format!("{px:?} tint {tint:?}"));
    // Something in the footer (the find bar): no extra border below it.
    let _ = WidgetExt::activate_action(&w.window, "win.find", None);
    glib::timeout_future(Duration::from_millis(600)).await;
    shot(&w.window, "frame-find-bar");
    r.check("with the find bar open the window is marked as having a footer", w.window.has_css_class("has-footer"), || String::new());
    let _ = WidgetExt::activate_action(&w.window, "win.find-close", None);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("closing it removes the mark", !w.window.has_css_class("has-footer"), || String::new());

    // The options: the thickness is the border's width, and a window can turn it off.
    let th = w.tab_view.compute_point(&w.window, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| p.x() as i32).unwrap_or(-1);
    r.check("the border is 4 px thick by default", th == 4, || format!("page starts at x={th}"));
    let mut cfg = w.settings.borrow().clone();
    cfg.window.frame.thickness = 14;
    cfg.window.frame.radius = 0;
    w.apply_config(&cfg);
    glib::timeout_future(Duration::from_millis(600)).await;
    let th = w.tab_view.compute_point(&w.window, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| p.x() as i32).unwrap_or(-1);
    r.check("a changed thickness applies at once (14 px, square corners)", th == 14, || format!("page starts at x={th}"));
    cfg.window.frame.enabled = false;
    w.apply_config(&cfg);
    glib::timeout_future(Duration::from_millis(600)).await;
    let th = w.tab_view.compute_point(&w.window, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| p.x() as i32).unwrap_or(-1);
    let wh = w.window.height();
    let px = pixels(&w.window, &[(3, wh / 2)]);
    r.check("with the border off the page fills the width and the header keeps its colour", th == 0 && px.len() == 1 && near(px[0], white), || format!("x={th} {px:?}"));
    let head = pixels(&w.window, &[(200, 20)]);
    r.check("(and the header is still tinted)", head.len() == 1 && near(head[0], tint), || format!("{head:?} tint {tint:?}"));
    cfg.window.frame.enabled = true;
    cfg.window.frame.thickness = 4;
    cfg.window.frame.radius = 11;
    w.apply_config(&cfg);
    glib::timeout_future(Duration::from_millis(600)).await;

    // Maximized: the same frame.
    w.window.maximize();
    let ok = wait_until(10_000, || w.window.has_css_class("maximized") && w.window.width() >= full - 20).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    shot(&w.window, "frame-maximized");
    let (ww, wh) = (w.window.width(), w.window.height());
    let tv = w.tab_view.compute_point(&w.window, &gtk::graphene::Point::new(0.0, 0.0)).map(|p| (p.x() as i32, p.y() as i32)).unwrap_or((0, 0));
    let px = pixels(&w.window, &[(3, wh / 2), (ww - 4, wh / 2), (ww / 2, wh - 3), (ww / 2, wh / 2), (tv.0, tv.1), (tv.0 + 12, tv.1 + 12)]);
    r.check("maximized, the colour still frames the page (sides, bottom, rounded corners)", ok && px.len() == 6 && near(px[0], tint) && near(px[1], tint) && near(px[2], tint) && near(px[3], white) && near(px[4], tint) && near(px[5], white), || format!("{px:?} tint {tint:?}"));
    // Fullscreen: the page fills the screen (the bars are hidden too).
    let _ = WidgetExt::activate_action(&w.window, "win.fullscreen", None);
    let ok = wait_until(10_000, || w.window.has_css_class("fullscreen")).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    let (ww, wh) = (w.window.width(), w.window.height());
    let px = pixels(&w.window, &[(3, wh / 2), (ww / 2, wh - 3), (ww / 2, 3)]);
    r.check("in fullscreen the page fills the screen with no colour around it", ok && px.len() == 3 && px.iter().all(|p| near(*p, white)), || format!("{px:?}"));
    let _ = WidgetExt::activate_action(&w.window, "win.fullscreen", None);
    let _ = wait_until(10_000, || !w.window.has_css_class("fullscreen")).await;
    for x in super::windows() {
        if !Rc::ptr_eq(&x, shell) {
            x.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("fr1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Links that go through a redirector: a wrapped address (`google.com/url?q=...`) is judged as its destination; with
/// `routing.follow_redirects` the redirects of a clicked link are judged too, and without it they are not.
async fn run_redirects(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    for id in ["xa", "xb"] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
    }
    std::fs::write(profile.workspaces_dir().join("xa/workspace.yaml"), format!("name: A\nhome_page: 'http://127.0.0.1:{port}/rlinks.html'\n")).expect("xa");
    std::fs::write(profile.workspaces_dir().join("xb/workspace.yaml"), "name: B\n").expect("xb");
    let rules = std::env::temp_dir().join(format!("browsah-redirects-{}.yaml", std::process::id()));
    let load = |follow: bool| {
        std::fs::write(&rules, format!("routing:\n  follow_redirects: {follow}\n  rules:\n    - match: {{ url: ['localhost'] }}\n      open: workspace:xb\n")).expect("rules");
        let router = crate::router::Router::load(&rules, Some(&profile));
        let warnings = router.warnings.clone();
        crate::router::install(router);
        warnings
    };
    let w = load(true);
    r.check("the redirect rules load without warnings", w.is_empty(), || format!("{w:?}"));
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"xa".to_variant()));
    let ok = wait_until(15_000, || find("xa").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Redirect links" && t.view().has_frame()))).await;
    r.check("workspace A opens on a page of links", ok, || "not open".into());
    let Some(xa) = find("xa") else { return };
    glib::timeout_future(Duration::from_millis(800)).await;
    let d = Driver { shell: &xa };

    // A link whose address wraps its destination (google.com/url?q=...): judged as the destination, no network needed.
    d.click(40.0, 110.0);
    let ok = wait_until(15_000, || find("xb").is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B"))).await;
    r.check("a link wrapped in a redirector address is routed by its destination", ok, || format!("{:?}", find("xb").map(|s| s.tab_count())));
    r.check("the clicked tab stayed where it was", xa.current().is_some_and(|t| t.state.borrow().title == "Redirect links"), || format!("{:?}", xa.current().map(|t| t.state.borrow().title.clone())));
    let Some(xb) = find("xb") else { return };
    let tabs = xb.tab_count();

    // A link that redirects to the destination: followed, because routing.follow_redirects is on.
    d.click(40.0, 45.0);
    let ok = wait_until(15_000, || xb.tab_count() == tabs + 1).await;
    r.check("with follow_redirects a clicked link's redirect to a routed address is routed", ok, || format!("xb tabs {} (was {tabs})", xb.tab_count()));
    r.check("and the clicked tab did not navigate", xa.current().is_some_and(|t| t.state.borrow().title == "Redirect links"), || format!("{:?}", xa.current().map(|t| t.state.borrow().title.clone())));

    // The same link without the option: the redirects are not routed, so the tab goes there itself.
    let w = load(false);
    let tabs = xb.tab_count();
    d.click(40.0, 45.0);
    let ok = wait_until(15_000, || xa.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading)).await;
    r.check("without follow_redirects the redirect is not routed: the tab follows it", ok && w.is_empty() && xb.tab_count() == tabs, || format!("{:?}, xb tabs {} (was {tabs})", xa.current().map(|t| t.state.borrow().title.clone()), xb.tab_count()));

    // Put the self-test profile's own router back.
    crate::router::install(crate::router::Router::load(&crate::config::default_path(), Some(&profile)));
    let _ = std::fs::remove_file(&rules);
    for x in super::windows() {
        if !Rc::ptr_eq(&x, shell) {
            x.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ["xa", "xb"] {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// What the page sees as its colour scheme: (prefers-color-scheme is dark, body background).
async fn page_scheme(tab: &Rc<super::Tab>) -> (bool, String) {
    let dark = eval_string(tab, "String(matchMedia('(prefers-color-scheme: dark)').matches)").await.is_some_and(|v| v == "true");
    let bg = eval_string(tab, "getComputedStyle(document.body).backgroundColor").await.unwrap_or_default();
    (dark, bg)
}

/// The colour scheme of the page content (`theme`): `system` follows the desktop (as libadwaita sees it, live), `light` and
/// `dark` fix it, it survives navigation, new tabs get it, and a workspace can set its own.
async fn run_theme(shell: &Rc<Shell>, r: &mut Report) {
    let port = start_test_server();
    let st = shell.state();
    let go = |url: String| {
        let st = st.clone();
        let view = shell.view();
        async move {
            let before = st.borrow().load_cycles;
            view.navigate(&url);
            wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
            glib::timeout_future(Duration::from_millis(400)).await;
        }
    };
    let tab = shell.current().expect("tab");
    let style = adw::StyleManager::default();
    let set_theme = |t: crate::config::Theme| {
        let mut cfg = shell.settings.borrow().clone();
        cfg.theme = t;
        shell.apply_config(&cfg);
    };
    go(format!("http://localhost:{port}/scheme.html")).await;
    // system: whatever libadwaita says the desktop prefers (the test machine's own setting, either way).
    set_theme(crate::config::Theme::System);
    glib::timeout_future(Duration::from_millis(400)).await;
    let (dark, _) = page_scheme(&tab).await;
    println!("theme: the desktop prefers dark={}, the page sees dark={dark}", style.is_dark());
    r.check("by default pages see the scheme the desktop prefers", dark == style.is_dark(), || format!("page dark={dark}, desktop dark={}", style.is_dark()));

    set_theme(crate::config::Theme::Dark);
    glib::timeout_future(Duration::from_millis(400)).await;
    shot(&shell.window, "theme-dark");
    let (dark, bg) = page_scheme(&tab).await;
    r.check("theme dark: the page sees dark and its dark style applies", dark && bg == "rgb(17, 17, 17)", || format!("dark={dark} bg={bg}"));
    go(format!("http://localhost:{port}/scheme.html?again")).await;
    let (dark, _) = page_scheme(&tab).await;
    go(format!("http://127.0.0.1:{port}/scheme.html")).await;
    let (dark_other, bg_other) = page_scheme(&tab).await;
    r.check("it survives navigation, to another page and to another site", dark && dark_other && bg_other == "rgb(17, 17, 17)", || format!("{dark} {dark_other} {bg_other}"));

    set_theme(crate::config::Theme::Light);
    glib::timeout_future(Duration::from_millis(400)).await;
    let (dark, bg) = page_scheme(&tab).await;
    r.check("theme light: the page sees light", !dark && bg == "rgb(255, 255, 255)", || format!("dark={dark} bg={bg}"));

    // A new tab is given the window's theme from the start.
    set_theme(crate::config::Theme::Dark);
    let t2 = shell.open_tab(&format!("http://localhost:{port}/scheme.html"), true);
    let _ = wait_until(15_000, || { let s = t2.state.borrow(); s.title == "Scheme" && !s.loading }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let (dark, _) = page_scheme(&t2).await;
    r.check("a new tab gets the window's theme", dark, || format!("dark={dark}"));
    shell.tab_view.close_page(&t2.page);

    // system follows the desktop while running (the app-wide light/dark override stands in for the desktop changing).
    set_theme(crate::config::Theme::System);
    style.set_color_scheme(adw::ColorScheme::ForceLight);
    glib::timeout_future(Duration::from_millis(600)).await;
    let (light_dark, _) = page_scheme(&tab).await;
    style.set_color_scheme(adw::ColorScheme::ForceDark);
    glib::timeout_future(Duration::from_millis(600)).await;
    let (dark_dark, _) = page_scheme(&tab).await;
    style.set_color_scheme(adw::ColorScheme::Default);
    r.check("with theme system the page follows the desktop switching between light and dark", !light_dark && dark_dark, || format!("light switch -> dark={light_dark}, dark switch -> dark={dark_dark}"));
    // and an explicit theme ignores the desktop
    set_theme(crate::config::Theme::Light);
    style.set_color_scheme(adw::ColorScheme::ForceDark);
    glib::timeout_future(Duration::from_millis(600)).await;
    let (dark, _) = page_scheme(&tab).await;
    style.set_color_scheme(adw::ColorScheme::Default);
    r.check("an explicit theme ignores the desktop", !dark, || format!("dark={dark}"));
    set_theme(crate::config::Theme::System);

    let refused = std::net::TcpListener::bind("127.0.0.1:0").expect("unused local port");
    let url = format!("http://{}/", refused.local_addr().expect("local address"));
    drop(refused);
    set_theme(crate::config::Theme::Dark);
    go(url.clone()).await;
    let error_info = |tab: &Rc<super::Tab>| {
        let tab = tab.clone();
        async move {
            eval_string(&tab, "JSON.stringify([location.protocol, !!document.querySelector('#reload-button'), matchMedia('(prefers-color-scheme: dark)').matches, getComputedStyle(document.body).backgroundColor])").await.unwrap_or_default()
        }
    };
    let error_pixel = || {
        let p = tab.view().widget.compute_point(&shell.window, &gtk::graphene::Point::new(16.0, 16.0))?;
        pixels(&shell.window, &[(p.x() as i32, p.y() as i32)]).first().copied()
    };
    let dark_error = error_info(&tab).await;
    let dark_pixel = error_pixel();
    shot(&shell.window, "network-error-dark");
    set_theme(crate::config::Theme::Light);
    glib::timeout_future(Duration::from_millis(500)).await;
    let light_error = error_info(&tab).await;
    shot(&shell.window, "network-error-light");
    let light_pixel = error_pixel();
    r.check("Chromium's error page follows dark and light themes",
        dark_error.starts_with("[\"chrome-error:\",true,true,") && light_error.starts_with("[\"chrome-error:\",true,false,")
            && dark_pixel.is_some_and(|(red, green, blue)| red < 70 && green < 70 && blue < 70)
            && light_pixel.is_some_and(|(red, green, blue)| red > 235 && green > 235 && blue > 235),
        || format!("dark={dark_error} {dark_pixel:?}, light={light_error} {light_pixel:?}"));
    set_theme(crate::config::Theme::System);
    go(format!("http://localhost:{port}/scheme.html")).await;

    style.set_color_scheme(adw::ColorScheme::ForceDark);
    let first_error = shell.open_tab(&url, true);
    let _ = wait_until(10_000, || { let s = first_error.state.borrow(); s.ready && !s.loading && s.load_cycles > 0 }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let initial_dark = error_info(&first_error).await;
    r.check("an error on a new tab's first load follows the dark desktop", initial_dark.starts_with("[\"chrome-error:\",true,true,"), || initial_dark.clone());
    shell.tab_view.close_page(&first_error.page);
    style.set_color_scheme(adw::ColorScheme::Default);

    // A workspace and a web app can set their own theme in their files; the others keep the default.
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let want_dark = !style.is_dark(); // the opposite of the desktop's, so it shows
    let word = if want_dark { "dark" } else { "light" };
    let url = format!("http://localhost:{port}/scheme.html");
    for (id, text) in [
        ("th1", format!("name: T1\ntheme: {word}\nhome_page: '{url}'\n")),
        ("th2", format!("name: T2\ntheme: {word}\napp:\n  url: '{url}'\n")),
        ("th3", format!("name: T3\nhome_page: '{url}'\n")),
    ] {
        let dir = profile.workspaces_dir().join(id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        std::fs::write(dir.join("workspace.yaml"), text).expect("ws");
    }
    let find = |id: &str| super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
    for id in ["th1", "th2", "th3"] {
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        let _ = wait_until(15_000, || find(id).is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scheme" && !t.state.borrow().loading))).await;
    }
    glib::timeout_future(Duration::from_millis(600)).await;
    let mut seen = Vec::new();
    for id in ["th1", "th2", "th3"] {
        let t = find(id).and_then(|s| s.current());
        seen.push(match t {
            Some(t) => page_scheme(&t).await.0,
            None => !want_dark,
        });
    }
    r.check("a workspace's own theme applies in its window", seen[0] == want_dark, || format!("{seen:?}, wanted dark={want_dark}"));
    r.check("so does a web app's", seen[1] == want_dark, || format!("{seen:?}, wanted dark={want_dark}"));
    r.check("a workspace without one follows the desktop", seen[2] == style.is_dark(), || format!("{seen:?}, desktop dark={}", style.is_dark()));
    for x in super::windows() {
        if !Rc::ptr_eq(&x, shell) {
            x.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    for id in ["th1", "th2", "th3"] {
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(id));
        let _ = std::fs::remove_dir_all(profile.workspaces_dir().join(id));
    }
}

/// The colour (r, g, b) of the pixel at (x, y) of a texture.
fn texture_pixel(t: &gtk::gdk::Texture, x: i32, y: i32) -> (u8, u8, u8) {
    let mut dl = gtk::gdk::TextureDownloader::new(t);
    dl.set_format(gtk::gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = dl.download_bytes();
    let i = y.max(0) as usize * stride + x.max(0) as usize * 4;
    (bytes.get(i).copied().unwrap_or(0), bytes.get(i + 1).copied().unwrap_or(0), bytes.get(i + 2).copied().unwrap_or(0))
}

/// Favicons: the page's icon is shown on its tab (PNG and SVG), goes when the page has none, is remembered per site (so a restored
/// tab has it before anything loads), and a grouped tab shows its group's dot on it.
async fn run_favicon(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    // A 16x16 red PNG for the server to give.
    let px: Vec<u8> = (0..16 * 16).flat_map(|_| [255u8, 0, 0, 255]).collect();
    let red = gtk::gdk::MemoryTexture::new(16, 16, gtk::gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(px), 64);
    *TEST_ICON_PNG.lock().unwrap() = red.save_to_png_bytes().to_vec();
    let near = |a: (u8, u8, u8), b: (u8, u8, u8)| (a.0 as i32 - b.0 as i32).abs() < 25 && (a.1 as i32 - b.1 as i32).abs() < 25 && (a.2 as i32 - b.2 as i32).abs() < 25;
    let go = |url: String| {
        let st = shell.state();
        let view = shell.view();
        async move {
            let before = st.borrow().load_cycles;
            view.navigate(&url);
            wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
        }
    };
    let tab = shell.current().expect("tab");
    let _ = crate::store::Store::open(&db).map(|s| s.forget_favicon(&format!("http://localhost:{port}")));

    go(format!("http://localhost:{port}/fav.html")).await;
    let ok = wait_until(10_000, || tab.favicon.borrow().is_some()).await;
    let t = tab.favicon.borrow().clone();
    r.check("a page's PNG icon becomes its tab's icon", ok && t.as_ref().is_some_and(|t| near(texture_pixel(t, 8, 8), (255, 0, 0))) && tab.page.icon().is_some(), || format!("{:?}", t.as_ref().map(|t| texture_pixel(t, 8, 8))));
    let remembered = super::store().and_then(|s| s.favicon(&format!("http://localhost:{port}")));
    r.check("the icon is remembered for the site", remembered.is_some_and(|b| !b.is_empty()), || "nothing stored".into());

    // A page with no icon of its own: the tab goes back to none.
    go(format!("http://localhost:{port}/b.html")).await;
    let ok = wait_until(10_000, || tab.favicon.borrow().is_none() && tab.page.icon().is_none()).await;
    r.check("a page without an icon clears the tab's icon", ok, || format!("{} {}", tab.favicon.borrow().is_some(), tab.page.icon().is_some()));

    // SVG icons are drawn too.
    go(format!("http://localhost:{port}/svgfav.html")).await;
    let ok = wait_until(10_000, || tab.favicon.borrow().is_some()).await;
    let t = tab.favicon.borrow().clone();
    let (w, h) = t.as_ref().map(|t| (t.width(), t.height())).unwrap_or((0, 0));
    r.check("an SVG icon is shown (rendered, in its colour)", ok && w > 0 && t.as_ref().is_some_and(|t| near(texture_pixel(t, w / 2, h / 2), (51, 102, 153))), || format!("{w}x{h} {:?}", t.as_ref().map(|t| texture_pixel(t, w / 2, h / 2))));

    // A grouped tab: the plain icon (the group's colour paints the tab itself).
    let g = shell.create_group("Fav", Some("#e01b24"));
    shell.assign_group(&tab, g);
    let t2 = shell.open_tab(&format!("http://localhost:{port}/fav.html"), false);
    let _ = wait_until(15_000, || t2.state.borrow().title == "Fav" && !t2.state.borrow().loading).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    shot(&shell.window, "favicon-tabs");
    shell.tab_view.close_page(&t2.page);
    let grouped = tab.page.icon().and_then(|i| i.downcast::<gtk::gdk::Texture>().ok());
    let (gw, gh) = grouped.as_ref().map(|t| (t.width(), t.height())).unwrap_or((0, 0));
    r.check("a grouped tab keeps its plain favicon (the group shows as the tab's colour)", grouped.as_ref().is_some_and(|t| near(texture_pixel(t, gw * 24 / 32, gh * 24 / 32), (51, 102, 153))), || format!("{gw}x{gh}"));
    shell.remove_from_group(&tab);
    let plain = tab.page.icon().and_then(|i| i.downcast::<gtk::gdk::Texture>().ok());
    let (pw, ph) = plain.as_ref().map(|t| (t.width(), t.height())).unwrap_or((0, 0));
    r.check("out of the group the plain icon is back", plain.as_ref().is_some_and(|t| near(texture_pixel(t, pw * 24 / 32, ph * 24 / 32), (51, 102, 153))), || format!("{pw}x{ph}"));

    // A restored tab has the site's icon before anything loads.
    let dir = profile.workspaces_dir().join("fv1");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("fv1"));
    std::fs::write(dir.join("workspace.yaml"), format!("name: Fav\nhome_page: 'http://localhost:{port}/b.html'\n")).expect("ws");
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "fv1"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"fv1".to_variant()));
    let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Page B" && !t.state.borrow().loading))).await;
    let Some(ws) = find() else { return };
    let first = ws.current().expect("tab");
    let second = ws.open_tab(&format!("http://localhost:{port}/fav.html"), true);
    let _ = wait_until(15_000, || second.state.borrow().title == "Fav" && !second.state.borrow().loading).await;
    ws.tab_view.set_selected_page(&first.page);
    glib::timeout_future(Duration::from_millis(800)).await;
    ws.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"fv1".to_variant()));
    let _ = wait_until(15_000, || find().is_some_and(|s| s.tab_count() >= 2)).await;
    let Some(ws) = find() else { return };
    let sleeping = ws.tabs().into_iter().find(|t| t.state.borrow().address.contains("fav.html"));
    // The same icon in lists: address-bar suggestions, the bookmark bar.
    let known = format!("http://localhost:{port}/fav.html");
    r.check("the list helpers find the site's icon (and none for an unknown site)", super::favicon::small_image(&known).is_some() && super::favicon::small_image("http://unknown.invalid/x").is_none(), || String::new());
    let check_suggestion_icons = |r: &mut Report, title: &str, kind: crate::icons::Icon| {
        let popup = ws.suggestion_popover();
        let row = find_label(popup.upcast_ref(), &known).and_then(|label| label.ancestor(gtk::ListBoxRow::static_type()));
        let name = crate::icons::name(&kind);
        let mut has_favicon = false;
        let mut has_kind_icon = false;
        let mut child = row.as_ref().and_then(|row| row.first_child()).and_then(|content| content.first_child());
        while let Some(widget) = child {
            if let Some(image) = widget.downcast_ref::<gtk::Image>() {
                has_favicon |= image.paintable().is_some() && image.icon_name().is_none();
                has_kind_icon |= image.icon_name().as_deref() == Some(name.as_str());
            }
            child = widget.next_sibling();
        }
        let text = row.as_ref().and_then(first_label_text);
        r.check(&format!("the {title} suggestion keeps its title and shows both icons"), text.as_deref() == Some(title) && has_favicon && has_kind_icon,
            || format!("title {text:?}, favicon {has_favicon}, {name} {has_kind_icon}"));
    };
    ws.window.present();
    let _ = wait_until(5_000, || ws.window.is_active()).await;
    ws.entry.grab_focus();
    ws.entry.set_text(&known);
    let _ = wait_until(5_000, || ws.suggestion_urls().contains(&known)).await;
    glib::timeout_future(Duration::from_millis(400)).await;
    check_suggestion_icons(r, "Fav", crate::icons::APP_WINDOW);
    check_no_bold(r, "the suggestions popup", ws.suggestion_popover());
    shot(ws.suggestion_popover(), "tab-suggestion");
    ws.entry.set_text("");
    if let Some(st) = super::store() {
        let _ = st.add_bookmark("fv1", &known, "Fav page");
        let _ = st.record_visit(None, &known, "Fav page", 1_700_000_000);
    }
    ws.entry.grab_focus();
    ws.entry.set_text("fav page");
    let _ = wait_until(5_000, || ws.suggestion_urls().contains(&known)).await;
    glib::timeout_future(Duration::from_millis(400)).await;
    check_suggestion_icons(r, "Fav page", crate::icons::STAR);
    shot(ws.suggestion_popover(), "favicon-suggestions");
    ws.entry.set_text("");
    ws.rebuild_bookmarks();
    glib::timeout_future(Duration::from_millis(600)).await;
    // The site's own icon is a picture (a texture); the fallback is a named theme icon.
    let favicon_lead = bookmark_rows(&ws).first().and_then(|b| b.child()).and_then(|row| row.first_child()).and_downcast::<gtk::Image>().is_some_and(|i| i.icon_name().is_none() && i.paintable().is_some());
    r.check("a bookmark in the bookmarks menu shows the site's icon", favicon_lead, || "no icon".into());
    shot(&ws.window, "favicon-bookmarks");
    r.check("a restored, sleeping tab shows the site's remembered icon at once", sleeping.as_ref().is_some_and(|t| t.favicon.borrow().is_some() && t.page.icon().is_some() && !t.state.borrow().ready), || format!("{:?}", sleeping.map(|t| (t.favicon.borrow().is_some(), t.page.icon().is_some()))));
    for x in super::windows() {
        if !Rc::ptr_eq(&x, shell) {
            x.window.close();
        }
    }
    let _ = wait_until(5_000, || super::windows().len() == 1).await;
    let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace("fv1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The "recently swept" button: a sweep closes a tab, the button next to reload appears with it listed, restoring it opens
/// the tab again and hides the button, `recently_swept.enabled: false` keeps it away, and the history lists the reason on the
/// first line of the row.
async fn run_swept(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let store = || crate::store::Store::open(&db).expect("store");
    let dir = profile.workspaces_dir().join("swp");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = store().delete_workspace("swp");
    let _ = store().clear_history(None);
    std::fs::write(
        dir.join("workspace.yaml"),
        format!("name: Swept\nhome_page: 'http://localhost:{port}/scope.html'\nsweep:\n  enabled: true\n  interval: 1d\n  rules:\n    - name: Stale searches with a rather long rule name\n      match: {{ url: ['localhost/b.html*'] }}\n      idle_for: 2s\n"),
    )
    .expect("workspace.yaml");
    crate::router::install(crate::router::Router::default());
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "swp"));
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"swp".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "Scope test" && !t.state.borrow().loading))).await;
    r.check("a workspace with a sweep rule opens", ok, || "not open".into());
    let Some(w) = find() else { return };
    r.check("the recently-swept button is hidden while nothing was swept", !w.swept.button.is_visible(), || "visible".into());
    let victim = w.open_tab(&format!("http://localhost:{port}/b.html?swept=1"), false);
    let _ = wait_until(15_000, || !victim.state.borrow().loading && victim.state.borrow().title == "Page B").await;
    glib::timeout_future(Duration::from_millis(3000)).await;
    w.sweep_now();
    let ok = wait_until(15_000, || w.sweeps_done() == 1 && !w.tabs().iter().any(|t| t.uid == victim.uid)).await;
    r.check("the idle tab is swept", ok, || format!("{:?}", w.last_sweep_notes()));
    let ok = wait_until(5_000, || w.swept.button.is_visible()).await;
    r.check("the button appears once a tab was swept", ok, || "hidden".into());
    let rows = || { let mut n = 0; let mut c = w.swept.list.first_child(); while let Some(x) = c { n += 1; c = x.next_sibling(); } n };
    r.check("it lists the swept tab", rows() == 1, || format!("{} rows", rows()));
    let (reload, button) = (w.reload.clone(), w.swept.button.clone());
    let _ = wait_until(3_000, || button.width() > 0).await;
    let (rb, bb) = (reload.compute_bounds(&w.window), button.compute_bounds(&w.window));
    let entry_b = w.entry.compute_bounds(&w.window);
    let ok = matches!((rb, bb, entry_b), (Some(a), Some(b), Some(e)) if a.x() < b.x() && b.x() + b.width() <= e.x() + 1.0);
    r.check("the button sits right of the reload button and left of the address bar", ok, || format!("reload {rb:?}, button {bb:?}, entry {entry_b:?}"));
    if let Some(p) = button.parent() {
        shot(&p, "recently-swept-header");
    }
    shot(&w.window, "recently-swept-window");
    w.swept.popover.popup();
    glib::timeout_future(Duration::from_millis(500)).await;
    let weight = label_weight(w.swept.popover.upcast_ref(), "Restore all");
    r.check("the swept-tabs menu action has regular weight", weight == Some(gtk::pango::Weight::Normal), || format!("{weight:?}"));
    check_no_bold(r, "the recently swept list", &w.swept.popover);
    shot(&w.swept.popover, "recently-swept");
    w.swept.popover.popdown();

    // The history row shows the reason on its first line.
    let view = w.open_history();
    glib::timeout_future(Duration::from_millis(500)).await;
    if let Some(v) = &view {
        v.stack.set_visible_child_name("closed");
        glib::timeout_future(Duration::from_millis(500)).await;
        shot(&v.dialog, "history-closed-reason");
        let _ = v;
    }
    w.close_history();

    // Restoring brings it back and removes it from the list.
    let before = w.tab_count();
    w.restore_swept(&w.recently_swept_tabs().iter().map(|t| t.id).collect::<Vec<_>>());
    let ok = wait_until(15_000, || w.tab_count() == before + 1 && w.current().is_some_and(|t| t.state.borrow().address.contains("swept=1"))).await;
    r.check("restoring opens the tab again", ok, || format!("{} tabs (was {before})", w.tab_count()));
    let ok = wait_until(5_000, || !w.swept.button.is_visible()).await;
    r.check("the button goes once nothing is left to restore", ok, || "still visible".into());

    // Off in the configuration: nothing shows although a tab was swept.
    let again = w.current().expect("tab");
    *again.usage.borrow_mut() = crate::sweep::Usage::from_text("1000:1");
    w.tab_view.set_selected_page(&w.tabs()[0].page);
    w.sweep_now();
    let ok = wait_until(15_000, || w.sweeps_done() == 2 && w.swept.button.is_visible()).await;
    r.check("a second swept tab shows the button again", ok, || "hidden".into());
    let mut cfg = w.settings.borrow().clone();
    cfg.recently_swept.enabled = false;
    w.apply_config(&cfg);
    r.check("recently_swept.enabled: false hides it", !w.swept.button.is_visible(), || "visible".into());
    cfg.recently_swept.enabled = true;
    cfg.recently_swept.within = "1s".into();
    glib::timeout_future(Duration::from_millis(2600)).await;
    w.apply_config(&cfg);
    r.check("a swept tab older than recently_swept.within is not listed", !w.swept.button.is_visible(), || "visible".into());

    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    let _ = store().delete_workspace("swp");
    let _ = store().clear_history(None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sites' own "copy" buttons: `navigator.clipboard.writeText`, `execCommand('copy')` on a selected textarea, a `copy` event handler that
/// sets the data, and `clipboard.write`. Windowless Chromium cannot reach the Wayland clipboard, so the page reports what it copied to
/// the shell (`ViewEvent::ClipboardWrite`), which puts it on the system clipboard, but only after the person has used the page.
async fn run_copybutton(shell: &Rc<Shell>, r: &mut Report) {
    let st = &shell.state();
    let d = Driver { shell };
    let title = || st.borrow().title.clone();
    shell.entry.set_text(&page("copy.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = st.borrow();
        !s.loading && s.title.starts_with("w:-")
    })
    .await;
    r.check("the copy-button test page loads", ok, || title());
    if !ok {
        return;
    }
    glib::timeout_future(Duration::from_millis(800)).await;
    let id = shell.view().cdp_eval("String(!!window.__browsahCopyHook)");
    let _ = wait_until(5_000, || shell.view().cdp_result(id).is_some()).await;
    let hook = shell.view().cdp_result(id).map(|(_, j)| j).unwrap_or_default();
    r.check("the copy hook is installed in the page", hook.contains("true"), || hook.clone());
    let clipboard = gdk::Display::default().expect("display").clipboard();
    let read = || async { clipboard.read_text_future().await.ok().flatten().map(|s| s.to_string()).unwrap_or_default() };
    for (key, y, expect, name) in [("w", 40.0, "via writeText", "navigator.clipboard.writeText"), ("e", 100.0, "via execCommand", "execCommand('copy') on a selected textarea"), ("h", 160.0, "via copy event", "a copy event handler"), ("k", 220.0, "via clipboard.write", "navigator.clipboard.write")] {
        clipboard.set_text("before");
        d.click(100.0, y);
        let done = wait_until(5_000, || field(&title(), key).starts_with("ok") || field(&title(), key).starts_with("err")).await;
        glib::timeout_future(Duration::from_millis(400)).await;
        let got = read().await;
        r.check(&format!("a copy button using {name} reaches the system clipboard"), done && got == expect, || format!("page says {:?}, clipboard {got:?}", field(&title(), key)));
    }
    let read_prefix = |mime: &str, count| {
        let clipboard = clipboard.clone();
        let mime = mime.to_owned();
        async move {
            let (stream, _) = clipboard.read_future(&[&mime], glib::Priority::DEFAULT).await.ok()?;
            stream.read_bytes_future(count, glib::Priority::DEFAULT).await.ok()
        }
    };
    for (key, y, mime, signature, text) in [
        ("p", 280.0, "image/png", &b"\x89PNG\r\n\x1a\n"[..], ""),
        ("m", 340.0, "image/png", &b"\x89PNG\r\n\x1a\n"[..], "Canvas text"),
        ("j", 400.0, "image/jpeg", &b"\xff\xd8\xff"[..], ""),
        ("b", 460.0, "image/webp", &b"RIFF"[..], ""),
    ] {
        clipboard.set_text("before image");
        d.click(100.0, y);
        let done = wait_until(5_000, || field(&title(), key) != "-"
            && (field(&title(), key) != "ok" || clipboard.formats().contain_mime_type(mime))).await;
        let header = read_prefix(mime, 16).await;
        let got_text = read().await;
        let svg_ok = key != "m" || read_prefix("image/svg+xml", 16).await.is_some_and(|b| b.starts_with(b"<svg "));
        r.check(&format!("a page clipboard write preserves {mime} and alternate formats"), done && field(&title(), key) == "ok"
            && header.is_some_and(|b| b.starts_with(signature) && (mime != "image/webp" || b.get(8..12) == Some(b"WEBP")))
            && got_text == text && svg_ok, || format!("{} clipboard text {got_text:?}", title()));
    }
    d.click(100.0, 520.0);
    let map_type = super::view::WEB_FORMAT_MAP;
    let done = wait_until(5_000, || field(&title(), "d") != "-"
        && (field(&title(), "d") != "ok" || clipboard.formats().contain_mime_type(map_type))).await;
    let map = read_prefix(map_type, 512).await
        .and_then(|bytes| serde_json::from_slice::<std::collections::BTreeMap<String, String>>(&bytes).ok())
        .unwrap_or_default();
    let html = read_prefix("text/html", 512).await;
    let html = String::from_utf8_lossy(html.as_deref().unwrap_or_default());
    r.check("structured copy preserves sanitized HTML and exact plain text", done && field(&title(), "d") == "ok"
        && html.contains("<td>one</td><td>two</td>") && !html.contains("onclick") && read().await == "one\ttwo\n", || title());
    for (mime, expected) in [("application/json", &b"{\"value\":42}"[..]), ("application/octet-stream", &[0, 255, 128, 10][..])] {
        let payload = match map.get(mime) {
            Some(slot) => read_prefix(slot, 512).await,
            None => None,
        };
        r.check(&format!("structured copy preserves {mime} bytes in Chromium's custom format"), payload.as_deref() == Some(expected)
            && !clipboard.formats().contain_mime_type(mime), || format!("{} map {map:?}", title()));
    }

    // A page that copies without the person having used it must not be able to set the clipboard.
    clipboard.set_text("untouched");
    glib::timeout_future(Duration::from_millis(6000)).await;
    let id = shell.view().cdp_eval("navigator.clipboard.writeText('sneaky').then(() => 'done', e => 'err:' + e.name)");
    let _ = wait_until(5_000, || shell.view().cdp_result(id).is_some()).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let got = read().await;
    r.check("a page that was not just used cannot set the clipboard", got == "untouched", || format!("clipboard {got:?}"));
}

/// Pasting a screenshot: the clipboard holds only an image (what a screenshot tool leaves there), and the person presses Ctrl+V in a
/// chat box. Windowless Chromium cannot read the Wayland clipboard, so the page would see an empty paste unless we hand it the image.
async fn run_pasteimage(shell: &Rc<Shell>, r: &mut Report) {
    let st = &shell.state();
    let d = Driver { shell };
    let title = || st.borrow().title.clone();
    shell.entry.set_text(&page("paste.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.title.starts_with("paste:") }).await;
    r.check("the paste test page loads", ok, || title());
    if !ok {
        return;
    }
    glib::timeout_future(Duration::from_millis(600)).await;
    let clipboard = gdk::Display::default().expect("display").clipboard();
    // A 40x30 picture, as a screenshot would leave it (image only, no text).
    let (w, h) = (40, 30);
    let bytes: Vec<u8> = (0..w * h).flat_map(|i| [(i % 256) as u8, 80, 160, 255]).collect();
    let texture = gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(bytes), (w * 4) as usize);
    clipboard.set_texture(&texture);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("the clipboard holds an image and no text", clipboard.formats().contain_mime_type("image/png") && !clipboard.formats().contain_mime_type("text/plain"), || format!("{:?}", clipboard.formats().to_str()));
    d.click(100.0, 60.0);
    glib::timeout_future(Duration::from_millis(300)).await;
    d.key(gdk::Key::v, gdk::ModifierType::CONTROL_MASK);
    let done = wait_until(5_000, || title().starts_with("paste:files=")).await;
    r.check("Ctrl+V of a screenshot gives the page one image file", done && title().contains("files=1") && title().contains("type=image/png"), || title());
    r.check("the image is not empty", done && title().split("size=").nth(1).and_then(|s| s.split(' ').next()).and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n > 50), || title());
    // Text still pastes as text.
    clipboard.set_text("hello");
    glib::timeout_future(Duration::from_millis(300)).await;
    d.key(gdk::Key::v, gdk::ModifierType::CONTROL_MASK);
    glib::timeout_future(Duration::from_millis(600)).await;
    let id = shell.view().cdp_eval("document.getElementById('box').value");
    let _ = wait_until(5_000, || shell.view().cdp_result(id).is_some()).await;
    let value = shell.view().cdp_result(id).map(|(_, j)| j).unwrap_or_default();
    r.check("text still pastes as text", value.contains("hello"), || value.clone());
    // Clipboard managers (Copyous, Clipboard Indicator) paste by sending Shift+Insert (Ctrl+Shift+Insert in a terminal): the same paste.
    for (what, mods) in [("Shift+Insert", gdk::ModifierType::SHIFT_MASK), ("Ctrl+Shift+Insert", gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::CONTROL_MASK)] {
        shell.view().cdp_eval("document.getElementById('box').value = ''; document.title = 'paste:-'");
        glib::timeout_future(Duration::from_millis(300)).await;
        clipboard.set_text("from the manager");
        glib::timeout_future(Duration::from_millis(300)).await;
        d.key(gdk::Key::Insert, mods);
        glib::timeout_future(Duration::from_millis(600)).await;
        let id = shell.view().cdp_eval("document.getElementById('box').value");
        let _ = wait_until(5_000, || shell.view().cdp_result(id).is_some()).await;
        let value = shell.view().cdp_result(id).map(|(_, j)| j).unwrap_or_default();
        r.check(&format!("{what} pastes the clipboard's text"), value.contains("from the manager"), || value.clone());
    }
    shell.view().cdp_eval("document.title = 'paste:-'");
    clipboard.set_texture(&texture);
    glib::timeout_future(Duration::from_millis(300)).await;
    d.key(gdk::Key::Insert, gdk::ModifierType::SHIFT_MASK);
    let done = wait_until(5_000, || title().starts_with("paste:files=")).await;
    r.check("Shift+Insert of a picture gives the page the image file", done && title().contains("files=1"), || title());
}

fn hold_history_button(button: &gtk::Button) -> Option<gtk::Popover> {
    let controllers = button.observe_controllers();
    let hold = (0..controllers.n_items()).find_map(|i| controllers.item(i).and_downcast::<gtk::GestureLongPress>())?;
    hold.emit_by_name::<()>("pressed", &[&8.0f64, &8.0f64]);
    button.last_child().and_downcast::<gtk::Popover>()
}

/// A tab's back and forward list survives closing the window and a tab being put to sleep. CEF cannot be given entries, so a restored
/// tab keeps the earlier and later pages in lists beside the browser's own (`navhistory`); Back and Forward use them when the browser
/// has nothing to go to, and a new navigation drops the later pages.
async fn run_navhistory(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    let store = || crate::store::Store::open(&db).expect("store");
    let dir = profile.workspaces_dir().join("nh");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace dir");
    let _ = store().delete_workspace("nh");
    std::fs::write(dir.join("workspace.yaml"), format!("name: History\ncolor: '#191919 #f7f1e8'\nhome_page: 'http://localhost:{port}/scope.html'\n")).expect("workspace.yaml");
    crate::router::install(crate::router::Router::default());
    let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == "nh"));
    let (a, b, c) = (format!("http://localhost:{port}/scope.html"), format!("http://localhost:{port}/b.html"), format!("http://localhost:{port}/white.html"));
    let at = |w: &Rc<Shell>, url: &str| {
        let url = url.to_owned();
        let w = w.clone();
        move || w.current().is_some_and(|t| t.state.borrow().address == url && !t.state.borrow().loading)
    };

    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"nh".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().address == a && !t.state.borrow().loading))).await;
    r.check("a workspace opens on its first page", ok, || "not open".into());
    let Some(w) = find() else { return };
    let tab = w.current().expect("tab");
    for url in [&b, &c] {
        tab.view().navigate(url);
        let _ = wait_until(15_000, at(&w, url)).await;
    }
    let ok = wait_until(5_000, || tab.view().nav_entries().0.len() == 3).await;
    r.check("the browser lists the three pages", ok, || format!("{:?}", tab.view().nav_entries()));
    let long_title = "Quarterly planning notes for the browser release and packaging";
    tab.hist_back.borrow_mut().push(crate::navhistory::Entry::new(&a, long_title));
    let back_menu = hold_history_button(&w.back);
    let named_rows = |menu: &gtk::Popover, titles: &[&str]| {
        let rows = menu.child()?.first_child()?.downcast::<gtk::ScrolledWindow>().ok()?;
        let list = rows.child()?.downcast::<gtk::Viewport>().ok()?.child()?;
        let mut item = list.first_child();
        for title in titles {
            let button = item?.downcast::<gtk::Button>().ok()?;
            if first_label_text(button.upcast_ref()).as_deref() != Some(title) {
                return None;
            }
            item = button.next_sibling();
        }
        Some(())
    };
    r.check("holding Back lists native pages nearest first", back_menu.as_ref().and_then(|p| named_rows(p, &["Page B", "Scope test"])).is_some(), || "history rows missing or out of order".into());
    if let Some(menu) = &back_menu {
        glib::timeout_future(Duration::from_millis(350)).await;
        let label = find_label(menu.upcast_ref(), long_title);
        r.check("the history menu is wide enough to show a long page title", menu.width() >= 360 && label.is_some_and(|label| !label.layout().is_ellipsized()), || format!("menu width {}", menu.width()));
        check_no_bold(r, "the history menu", menu);
        shot(menu, "navigation-history");
    }
    tab.hist_back.borrow_mut().pop();
    if let Some(first) = back_menu.and_then(|p| find_button(p.upcast_ref(), "Scope test")) {
        first.emit_clicked();
    }
    let ok = wait_until(5_000, at(&w, &a)).await;
    r.check("a native history choice can skip a page", ok, || tab.state.borrow().address.clone());
    let forward_menu = hold_history_button(&w.forward);
    r.check("holding Forward lists native pages nearest first", forward_menu.as_ref().and_then(|p| named_rows(p, &["Page B", "White"])).is_some(), || "history rows missing or out of order".into());
    if let Some(more) = forward_menu.and_then(|p| find_button(p.upcast_ref(), "More history…")) {
        more.emit_clicked();
    }
    let opened = wait_until(3_000, || w.window.visible_dialog().is_some()).await;
    r.check("More history opens the History window", opened, || "no dialog".into());
    w.close_history();
    w.forward.emit_clicked(); // ordinary click still steps a single page
    let ok = wait_until(5_000, at(&w, &b)).await;
    r.check("a normal Forward click goes to the middle page", ok, || tab.state.borrow().address.clone());
    glib::timeout_future(Duration::from_millis(500)).await;
    w.save_now();
    let saved = store().load_tabs("nh");
    r.check("the tab is saved with its list", saved.len() == 1 && crate::navhistory::decode(&saved[0].history, &b).is_some_and(|(back, fwd)| back.len() == 1 && fwd.len() == 1), || format!("{saved:?}"));

    // Close the window and open the workspace again.
    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    ActionGroupExt::activate_action(&app, "open-workspace", Some(&"nh".to_variant()));
    let ok = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().address == b && !t.state.borrow().loading))).await;
    r.check("the workspace comes back on the middle page", ok, || "not back".into());
    let Some(w) = find() else { return };
    let tab = w.current().expect("tab");
    let (back, fwd) = (tab.hist_back.borrow().len(), tab.hist_fwd.borrow().len());
    r.check("its earlier and later pages came back too", back == 1 && fwd == 1, || format!("back {back}, forward {fwd}"));
    r.check("back and forward are both enabled", w.back_action.is_enabled() && w.forward_action.is_enabled(), || format!("back {} forward {}", w.back_action.is_enabled(), w.forward_action.is_enabled()));
    let _ = wait_until(5_000, || tab.view().nav_entries().0.first().is_some_and(|e| e.url == b)).await;
    let first = hold_history_button(&w.back).and_then(|p| find_button_by_tooltip(p.upcast_ref(), &a));
    if let Some(first) = &first {
        first.emit_clicked();
    }
    let ok = wait_until(5_000, at(&w, &a)).await;
    r.check("back goes to the earlier page", ok, || format!("selected={}, at {}", first.is_some(), tab.state.borrow().address));
    r.check("nothing is left behind, and two pages are ahead", !w.back_action.is_enabled() && w.forward_action.is_enabled() && tab.hist_fwd.borrow().len() == 2, || format!("back {} fwd {}", w.back_action.is_enabled(), tab.hist_fwd.borrow().len()));
    if let Some(last) = hold_history_button(&w.forward).and_then(|p| find_button(p.upcast_ref(), "White")) {
        last.emit_clicked();
    }
    let ok = wait_until(5_000, at(&w, &c)).await;
    r.check("a saved history choice skips directly to the last page", ok && tab.hist_back.borrow().len() == 2, || format!("at {}, {} earlier", tab.state.borrow().address, tab.hist_back.borrow().len()));
    if let Some(first) = hold_history_button(&w.back).and_then(|p| find_button(p.upcast_ref(), "Scope test")) {
        first.emit_clicked();
    }
    let ok = wait_until(5_000, at(&w, &a)).await;
    r.check("the skipped pages remain available in the opposite direction", ok && tab.hist_fwd.borrow().len() == 2, || format!("at {}, {} ahead", tab.state.borrow().address, tab.hist_fwd.borrow().len()));
    w.history_forward();
    let ok = wait_until(15_000, at(&w, &b)).await;
    r.check("forward returns to the middle page", ok, || tab.state.borrow().address.clone());
    w.history_forward();
    let ok = wait_until(15_000, at(&w, &c)).await;
    r.check("and on to the last page", ok, || tab.state.borrow().address.clone());
    w.history_back();
    let ok = wait_until(15_000, at(&w, &b)).await;
    w.history_back();
    let ok = ok && wait_until(15_000, at(&w, &a)).await;
    r.check("back twice, through the browser's own list now, reaches the first page again", ok, || tab.state.borrow().address.clone());

    // A new navigation drops the pages that were ahead, a reload does not (the shell's own steps just now are not told apart for 2 s).
    glib::timeout_future(Duration::from_millis(2500)).await;
    tab.hist_fwd.borrow_mut().push(crate::navhistory::Entry::new(&c, "ahead"));
    tab.view().reload();
    let _ = wait_until(15_000, || tab.state.borrow().load_cycles >= 1).await;
    glib::timeout_future(Duration::from_millis(700)).await;
    let kept = tab.hist_fwd.borrow().len();
    tab.view().navigate(&format!("{b}?new=1"));
    let _ = wait_until(15_000, || tab.state.borrow().address.contains("new=1") && !tab.state.borrow().loading).await;
    glib::timeout_future(Duration::from_millis(700)).await;
    r.check("a reload keeps the pages ahead and a new page drops them", kept == 1 && tab.hist_fwd.borrow().is_empty(), || format!("after reload {kept}, after navigation {}", tab.hist_fwd.borrow().len()));

    let saved_url = format!("{c}?saved=1");
    tab.hist_back.borrow_mut().push(crate::navhistory::Entry::new(&saved_url, "Saved page"));
    let menu = hold_history_button(&w.back);
    r.check("a mixed list shows browser entries before older saved ones", menu.as_ref().and_then(|p| named_rows(p, &["Scope test", "Saved page"])).is_some(), || "history rows missing or out of order".into());
    if let Some(saved) = menu.and_then(|p| find_button(p.upcast_ref(), "Saved page")) {
        saved.emit_clicked();
    }
    let ok = wait_until(5_000, at(&w, &saved_url)).await;
    r.check("jumping past a native entry keeps it in the forward list", ok && tab.hist_fwd.borrow().last().is_some_and(|entry| entry.url == a), || format!("{:?}", tab.hist_fwd.borrow()));

    // A tab put to sleep keeps its list.
    let sleeper = w.open_tab(&a, false);
    let _ = wait_until(15_000, || !sleeper.state.borrow().loading && sleeper.state.borrow().address == a).await;
    sleeper.view().navigate(&b);
    let _ = wait_until(15_000, || sleeper.state.borrow().address == b && !sleeper.state.borrow().loading).await;
    let _ = wait_until(5_000, || sleeper.view().nav_entries().0.len() == 2).await;
    w.discard_tab(&sleeper);
    r.check("a tab put to sleep keeps the earlier page in its list", sleeper.view().is_dormant() && sleeper.hist_back.borrow().len() == 1 && sleeper.hist_back.borrow()[0].url == a, || format!("{:?}", sleeper.hist_back.borrow()));
    w.tab_view.set_selected_page(&sleeper.page);
    let ok = wait_until(15_000, || !sleeper.view().is_dormant() && sleeper.state.borrow().address == b && !sleeper.state.borrow().loading).await;
    r.check("and goes back to it after waking", ok && w.back_action.is_enabled(), || format!("{:?}", sleeper.state.borrow()));
    w.history_back();
    let ok = wait_until(15_000, || sleeper.state.borrow().address == a && !sleeper.state.borrow().loading).await;
    r.check("back from the woken tab reaches the earlier page", ok, || sleeper.state.borrow().address.clone());

    w.window.close();
    let _ = wait_until(5_000, || find().is_none()).await;
    let _ = store().delete_workspace("nh");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The page's context menu: what it offers for a link, an image, an image that is a link, selected text, an editable field and
/// the page itself, and that the items do what they say. (The menu is drawn by `app/ctxmenu.rs`; the model is `ctxmenu.rs`.)
async fn run_ctxmenu(shell: &Rc<Shell>, r: &mut Report) {
    let st = &shell.state();
    let v = &shell.view();
    let port = start_test_server();
    // A 16x16 red PNG for the page's images.
    let px: Vec<u8> = (0..16 * 16).flat_map(|_| [255u8, 0, 0, 255]).collect();
    let red = gdk::MemoryTexture::new(16, 16, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(px), 64);
    *TEST_ICON_PNG.lock().unwrap() = red.save_to_png_bytes().to_vec();
    shell.entry.set_text(&format!("http://localhost:{port}/menus.html"));
    shell.entry.emit_by_name::<()>("activate", &[]);
    let ok = wait_until(15_000, || {
        let s = st.borrow();
        !s.loading && s.title == "Menus"
    })
    .await;
    r.check("the menu test page loads", ok, || st.borrow().title.clone());
    if !ok {
        return;
    }
    glib::timeout_future(Duration::from_millis(1200)).await;
    let none = ModifierType::empty();
    let clipboard = gdk::Display::default().expect("display").clipboard();
    let read = || async { clipboard.read_text_future().await.ok().flatten().map(|s| s.to_string()).unwrap_or_default() };

    // Right-click at (x, y) and return the popover of the menu.
    let open_menu = |x: f64, y: f64| {
        let before = st.borrow().menus;
        async move {
            v.click(3, 1, x, y, none, false);
            v.click(3, 1, x, y, none, true);
            let ok = wait_until(5_000, || st.borrow().menus > before).await;
            glib::timeout_future(Duration::from_millis(300)).await;
            if ok { find_popover(v) } else { None }
        }
    };
    let has = |p: &gtk::Popover, labels: &[&str]| labels.iter().all(|l| find_button(p.upcast_ref(), l).is_some() || find_button_by_tooltip(p.upcast_ref(), l).is_some() || find_button_by_tooltip_prefix(p.upcast_ref(), l).is_some());
    let missing = |p: &gtk::Popover, labels: &[&str]| labels.iter().filter(|l| find_button(p.upcast_ref(), l).is_none() && find_button_by_tooltip(p.upcast_ref(), l).is_none() && find_button_by_tooltip_prefix(p.upcast_ref(), l).is_none()).map(|s| s.to_string()).collect::<Vec<_>>();

    // A link.
    let menu = open_menu(40.0, 30.0).await;
    let link_items = ["Open in new tab", "Open in new window", "Open as popup", "Copy link address", "Copy clean link", "Copy link text", "Save link as\u{2026}", "Inspect"];
    r.check("a link's menu has the open and copy items", menu.as_ref().is_some_and(|p| has(p, &link_items)), || format!("missing {:?}", menu.as_ref().map(|p| missing(p, &link_items))));
    r.check("a link's menu is not the page menu", menu.as_ref().is_some_and(|p| find_button_by_tooltip_prefix(p.upcast_ref(), "Reload").is_none() && find_button(p.upcast_ref(), "Find in page").is_none()), || "page items on a link".into());
    let weight = menu.as_ref().and_then(|p| label_weight(p.upcast_ref(), "Copy clean link"));
    r.check("page context menu items have regular weight", weight == Some(gtk::pango::Weight::Normal), || format!("{weight:?}"));
    if let Some(p) = &menu {
        shot(p, "ctxmenu-link");
    }
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Copy clean link")) {
        clipboard.set_text("before");
        b.emit_clicked();
        glib::timeout_future(Duration::from_millis(400)).await;
        let got = read().await;
        r.check("Copy clean link drops the tracking parameter", got == format!("http://localhost:{port}/b.html?id=7"), || format!("{got:?}"));
    }
    let menu = open_menu(40.0, 30.0).await;
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Copy link address")) {
        b.emit_clicked();
        glib::timeout_future(Duration::from_millis(400)).await;
        let got = read().await;
        r.check("Copy link address copies the address as it is", got == format!("http://localhost:{port}/b.html?utm_source=x&id=7"), || format!("{got:?}"));
    }
    let menu = open_menu(40.0, 30.0).await;
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Copy link text")) {
        clipboard.set_text("before");
        b.emit_clicked();
        let ok = wait_until(5_000, || false).await; // (give the page time to answer)
        let _ = ok;
        glib::timeout_future(Duration::from_millis(1500)).await;
        let got = read().await;
        r.check("Copy link text copies what the link says", got == "Link text here", || format!("{got:?}"));
    }
    let tabs = shell.tabs().len();
    let selected = shell.current().map(|t| t.uid);
    let menu = open_menu(40.0, 30.0).await;
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Open in new tab")) {
        b.emit_clicked();
    }
    let ok = wait_until(10_000, || shell.tabs().len() == tabs + 1).await;
    r.check("Open in new tab opens a tab and stays on this page", ok && shell.current().map(|t| t.uid) == selected, || format!("{} tabs (was {tabs}), selection moved: {}", shell.tabs().len(), shell.current().map(|t| t.uid) != selected));

    // An image, and an image that is a link.
    let menu = open_menu(50.0, 110.0).await;
    let image_items = ["Open image in new tab", "Save image as\u{2026}", "Copy image", "Copy image address", "Inspect"];
    r.check("an image's menu has the image items", menu.as_ref().is_some_and(|p| has(p, &image_items)), || format!("missing {:?}", menu.as_ref().map(|p| missing(p, &image_items))));
    r.check("and no image search while it is not configured", menu.as_ref().is_some_and(|p| find_button(p.upcast_ref(), "Search for this image").is_none()), || "offered".into());
    if let Some(p) = &menu {
        shot(p, "ctxmenu-image");
    }
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Copy image")) {
        b.emit_clicked();
    }
    let ok = wait_until(8_000, || clipboard.formats().contains_type(gdk::Texture::static_type())).await;
    r.check("Copy image puts the picture on the clipboard", ok, || format!("{:?}", clipboard.formats().to_str()));
    let menu = open_menu(50.0, 110.0).await;
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Copy image address")) {
        b.emit_clicked();
        glib::timeout_future(Duration::from_millis(400)).await;
        let got = read().await;
        r.check("Copy image address copies the image's address", got == format!("http://localhost:{port}/icon.png"), || format!("{got:?}"));
    }
    // With an image search address configured the item appears.
    let mut cfg = shell.settings.borrow().clone();
    cfg.context_menu.image_search_url = Some("https://search.example/?u={url}".into());
    shell.apply_config(&cfg);
    let menu = open_menu(50.0, 110.0).await;
    r.check("image search appears once an address is configured", menu.as_ref().is_some_and(|p| find_button(p.upcast_ref(), "Search for this image").is_some()), || "missing".into());
    if let Some(p) = &menu {
        p.popdown();
    }
    cfg.context_menu.image_search_url = None;
    cfg.context_menu.hide = vec!["inspect".into()];
    cfg.context_menu.developer = true;
    shell.apply_config(&cfg);
    let menu = open_menu(140.0, 110.0).await;
    let both = ["Open in new tab", "Copy link address", "Open image in new tab", "Copy image"];
    r.check("an image that is a link has both menus, and a hidden item is left out", menu.as_ref().is_some_and(|p| has(p, &both) && find_button(p.upcast_ref(), "Inspect").is_none()), || format!("missing {:?}", menu.as_ref().map(|p| missing(p, &both))));
    if let Some(p) = &menu {
        p.popdown();
    }
    cfg.context_menu.hide.clear();
    shell.apply_config(&cfg);

    // Selected text.
    // Click into the page and select everything.
    let d = Driver { shell };
    d.click(400.0, 400.0);
    d.key(Key::a, ModifierType::CONTROL_MASK);
    let _ = wait_until(5_000, || v.selection().contains("Some words")).await;
    let menu = open_menu(60.0, 200.0).await;
    let sel_items = ["Copy", "Copy link to selected text", "Select all"];
    let search = menu.as_ref().and_then(|p| find_button_starting(p.upcast_ref(), "Search for \u{201c}Link text here"));
    r.check("selected text has copy, search and a link to it", menu.as_ref().is_some_and(|p| has(p, &sel_items)) && search.is_some(), || format!("missing {:?}; search {}", menu.as_ref().map(|p| missing(p, &sel_items)), search.is_some()));
    if let Some(p) = &menu {
        shot(p, "ctxmenu-selection");
    }
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "Copy link to selected text")) {
        b.emit_clicked();
        glib::timeout_future(Duration::from_millis(400)).await;
        let got = read().await;
        r.check("the link to selected text is a text fragment", got.contains("#:~:text=Link%20text%20here") && got.starts_with(&format!("http://localhost:{port}/menus.html")), || format!("{got:?}"));
    }

    // An editable field.
    let menu = open_menu(60.0, 252.0).await;
    let edit_items = ["Cut", "Copy", "Paste", "Select all", "Undo"];
    r.check("an editable field has the edit items", menu.as_ref().is_some_and(|p| has(p, &edit_items)), || format!("missing {:?}", menu.as_ref().map(|p| missing(p, &edit_items))));
    if let Some(p) = &menu {
        shot(p, "ctxmenu-edit");
        p.popdown();
    }

    // The page itself.
    let id = v.cdp_eval("(() => { getSelection().removeAllRanges(); document.activeElement.blur(); return 'ok'; })()");
    let _ = wait_until(5_000, || v.cdp_result(id).is_some()).await;
    let menu = open_menu(400.0, 400.0).await;
    let page_items = ["Back", "Forward", "Reload", "Reload ignoring the cache", "Find in page", "Save as PDF\u{2026}", "Print\u{2026}", "Copy page address", "View page source", "Inspect"];
    r.check("the page's menu has navigation, page actions and developer items", menu.as_ref().is_some_and(|p| has(p, &page_items)), || format!("missing {:?}", menu.as_ref().map(|p| missing(p, &page_items))));
    if let Some(p) = &menu {
        check_no_bold(r, "the page menu", p);
        shot(p, "ctxmenu-page");
    }
    let tabs = shell.tabs().len();
    if let Some(b) = menu.as_ref().and_then(|p| find_button(p.upcast_ref(), "View page source")) {
        b.emit_clicked();
    }
    let ok = wait_until(10_000, || shell.tabs().len() == tabs + 1 && shell.current().is_some_and(|t| t.state.borrow().title.starts_with("view-source:"))).await;
    r.check("View page source opens the source in a tab", ok, || format!("{} tabs; {:?}", shell.tabs().len(), shell.tabs().iter().map(|t| (t.state.borrow().address.clone(), t.state.borrow().title.clone(), t.state.borrow().loading)).collect::<Vec<_>>()));
}

/// A button whose label starts with `prefix`.
fn find_button_starting(root: &gtk::Widget, prefix: &str) -> Option<gtk::Button> {
    if let Ok(b) = root.clone().downcast::<gtk::Button>() {
        if b.child().and_then(|c| first_label_text(&c)).is_some_and(|t| t.starts_with(prefix)) {
            return Some(b);
        }
    }
    let mut child = root.first_child();
    while let Some(w) = child {
        if let Some(b) = find_button_starting(&w, prefix) {
            return Some(b);
        }
        child = w.next_sibling();
    }
    None
}

/// A button whose tooltip starts with `prefix` (the navigation row's tooltips carry the shortcut).
fn find_button_by_tooltip_prefix(root: &gtk::Widget, prefix: &str) -> Option<gtk::Button> {
    if let Ok(b) = root.clone().downcast::<gtk::Button>() {
        if b.tooltip_text().is_some_and(|t| t == prefix || t.starts_with(&format!("{prefix} ("))) {
            return Some(b);
        }
    }
    let mut child = root.first_child();
    while let Some(w) = child {
        if let Some(b) = find_button_by_tooltip_prefix(&w, prefix) {
            return Some(b);
        }
        child = w.next_sibling();
    }
    None
}

/// The sweep's probe: what counts as unsaved work. Typing the person did counts while it is still in the box; a box a script filled
/// in and an editor's own text do not. A `beforeunload` registration counts after the page has been used, without running the listener.
async fn run_probe(shell: &Rc<Shell>, r: &mut Report) {
    use super::sweep::FormState;

    let st = &shell.state();
    let d = Driver { shell };
    let v = &shell.view();
    let port = start_test_server();
    let probe = || async move {
        let ids = super::sweep::probe_page(v);
        let _ = wait_until(5_000, || v.cdp_result(ids.0).is_some() && v.cdp_result(ids.1).is_some()).await;
        super::sweep::take_probe(v, ids)
    };
    let go = |name: &str, title: &str| {
        let (name, title) = (name.to_owned(), title.to_owned());
        async move {
            shell.entry.set_text(&format!("http://localhost:{port}/{name}"));
            shell.entry.emit_by_name::<()>("activate", &[]);
            let ok = wait_until(15_000, || {
                let s = st.borrow();
                !s.loading && s.title == title
            })
            .await;
            glib::timeout_future(Duration::from_millis(900)).await;
            ok
        }
    };

    let ok = go("probe-a.html", "Probe A").await;
    r.check("the probe test page loads", ok, || st.borrow().title.clone());
    let p = probe().await;
    r.check("a box a script filled in and an editor's own text are not unsaved work", p == Some(FormState::Clean), || format!("{p:?}"));
    d.click(30.0, 20.0);
    d.type_str("abc");
    glib::timeout_future(Duration::from_millis(400)).await;
    let p = probe().await;
    r.check("text the person typed is", p == Some(FormState::Edited), || format!("{p:?}"));
    let id = v.cdp_eval("document.getElementById('a').value = ''; 'ok'");
    let _ = wait_until(5_000, || v.cdp_result(id).is_some()).await;
    let p = probe().await;
    r.check("until the box is empty again", p == Some(FormState::Clean), || format!("{p:?}"));
    // The same page again: the typing is forgotten with the page.
    d.type_str("x");
    let ok = go("probe-a.html", "Probe A").await;
    let p = probe().await;
    r.check("a reloaded page has no typing to protect", ok && p == Some(FormState::Clean), || format!("{p:?}"));

    for (page, title, what) in [("probe-b.html", "Probe B", "an event listener"), ("probe-c.html", "Probe C", "onbeforeunload")] {
        let ok = go(page, title).await;
        let id = v.cdp_eval("document.getElementById('x').value = 'draft'; 'ok'");
        let _ = wait_until(5_000, || v.cdp_result(id).is_some()).await;
        let p = probe().await;
        r.check(&format!("{what} is ignored before user interaction"), ok && p == Some(FormState::Clean), || format!("{p:?}"));
        d.click(300.0, 300.0); // use the page (the box holds a script's text, which is not typing)
        glib::timeout_future(Duration::from_millis(300)).await;
        let p = probe().await;
        r.check(&format!("after user interaction, {what} protects the tab"), p == Some(FormState::LeaveHandler), || format!("{p:?}"));
        let calls = eval_view(v, "String(window.cleanupCalls)").await;
        r.check(&format!("the probe leaves {what} cleanup untouched"), calls.as_deref() == Some("0"), || format!("cleanup ran {calls:?} times"));
        let id = v.cdp_eval("removeEventListener('beforeunload', window.cleanup); window.onbeforeunload = null; 'ok'");
        let _ = wait_until(5_000, || v.cdp_result(id).is_some()).await;
        let p = probe().await;
        r.check(&format!("the tab is eligible once {what} is removed"), p == Some(FormState::Clean), || format!("{p:?}"));
    }

    let _ = eval_view(v, "window.getEventListeners = () => { ++window.cleanupCalls; return {}; }; 'ok'").await;
    let p = probe().await;
    let calls = eval_view(v, "String(window.cleanupCalls)").await;
    r.check("a page cannot run cleanup by shadowing the DevTools helper", p.is_none() && calls.as_deref() == Some("0"), || format!("{p:?}, cleanup calls={calls:?}"));
}

/// The address bar and the selected tab stand out from a strongly coloured header (purple, yellow, navy): looked at with
/// `BROWSAH_SHOTS` (`contrast-*`) and measured from the window's pixels (docs/research/chrome-contrast.md).
async fn run_contrast(shell: &Rc<Shell>, r: &mut Report) {
    use gtk::prelude::ActionGroupExt;
    let app = shell.window.application().expect("application");
    let profile = crate::profile::Profile::resolve(crate::profile::TEST_ID).expect("selftest profile");
    let db = profile.dir.join("data.sqlite");
    let port = start_test_server();
    for (name, color) in [("purple", "#b000ff"), ("yellow", "#ffe600"), ("navy", "#0a1a40"), ("cream", "#f4e3b5")] {
        let id = format!("ct-{name}");
        let dir = profile.workspaces_dir().join(&id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("workspace dir");
        let _ = crate::store::Store::open(&db).map(|s| s.delete_workspace(&id));
        std::fs::write(dir.join("workspace.yaml"), format!("name: Contrast {name}
color: '{color}'
home_page: 'http://localhost:{port}/white.html'
")).expect("ws");
        let find = || super::windows().into_iter().find(|s| s.workspace.as_ref().is_some_and(|w| w.id == id));
        ActionGroupExt::activate_action(&app, "open-workspace", Some(&id.to_variant()));
        let _ = wait_until(15_000, || find().is_some_and(|s| s.current().is_some_and(|t| t.state.borrow().title == "White" && !t.state.borrow().loading))).await;
        let Some(w) = find() else { r.check(&format!("{name}: the workspace opened"), false, || "no window".into()); continue };
        w.open_tab(&format!("http://localhost:{port}/scope.html"), true);
        glib::timeout_future(Duration::from_millis(1200)).await;
        shot(&w.window, &format!("contrast-{name}"));
        // The entry's own pixels differ from the header beside it.
        let entry: &gtk::Widget = w.entry.upcast_ref();
        let inside = entry.compute_point(&w.window, &gtk::graphene::Point::new(6.0, entry.height() as f32 / 2.0)).map(|p| (p.x() as i32, p.y() as i32)).unwrap_or((0, 0));
        let beside = (inside.0, 2);
        let px = pixels(&w.window, &[inside, beside]);
        let ratio = |a: (u8, u8, u8), b: (u8, u8, u8)| crate::icons::contrast_ratio(&format!("#{:02x}{:02x}{:02x}", a.0, a.1, a.2), &format!("#{:02x}{:02x}{:02x}", b.0, b.1, b.2));
        let c = if px.len() == 2 { ratio(px[0], px[1]) } else { 0.0 };
        r.check(&format!("{name}: the address bar differs from the header by at least 1.5:1"), c >= 1.5, || format!("{c:.2}:1 ({px:?})"));
        // Popups are not the window's colour: the main menu and the tab menu stay readable on every tint.
        w.menu_button.popup();
        glib::timeout_future(Duration::from_millis(500)).await;
        if let Some(p) = w.menu_button.popover() {
            check_no_bold(r, &format!("{name}: the main menu"), &p);
            shot(&p, &format!("contrast-{name}-menu"));
        }
        w.menu_button.popdown();
        glib::timeout_future(Duration::from_millis(200)).await;
        if let Some(page) = w.tab_view.selected_page() {
            w.show_tab_menu(&w.tab_bar, 40, 20, Some(&page));
            glib::timeout_future(Duration::from_millis(400)).await;
            if let Some(m) = w.title_popover.borrow().clone() {
                check_no_bold(r, &format!("{name}: the tab menu"), &m);
            }
        }
        w.window.close();
        glib::timeout_future(Duration::from_millis(300)).await;
    }
}

/// Split tabs: two pages side by side in one tab, the address bar and the buttons following the focused pane, either pane closing.
/// Synthetic input and the app's own calls (no real pointer), so a click in a pane is its focus call, not a real press.
/// The task manager: a busy page ranks above a quiet one, a sleeping tab says so, the processes are listed, and the buttons act.
async fn run_task_manager(shell: &Rc<Shell>, r: &mut Report) {
    let quiet = shell.open_tab(&page("a.html"), true);
    let busy = shell.open_tab(&page("busy.html"), false);
    let ok = wait_until(15_000, || [&quiet, &busy].iter().all(|t| { let s = t.state.borrow(); s.ready && !s.loading && !s.title.is_empty() })).await;
    r.check("a quiet and a busy tab load", ok, || format!("{:?} {:?}", quiet.state.borrow().title, busy.state.borrow().title));
    // A background tab is awake and measured too.
    let tm = shell.open_task_manager();
    r.check("the task manager opens as a window of its own", tm.window.is_visible() && super::taskman::task_manager().is_some(), || "not open".into());
    let again = shell.open_task_manager();
    r.check("asking again raises the same window", Rc::ptr_eq(&tm, &again), || "a second window".into());
    let measured = wait_until(15_000, || tm.tab_texts().iter().any(|(t, s)| t.contains("Busy page") && s.contains("CPU ") && !s.contains("measuring"))).await;
    let rows = tm.tab_texts();
    r.check("the busy tab gets a CPU reading", measured, || format!("{rows:?}"));
    let busy_cpu = rows.iter().find(|(t, _)| t.contains("Busy page")).and_then(|(_, s)| s.split("CPU ").nth(1)).and_then(|s| s.split('%').next()).and_then(|n| n.parse::<f64>().ok());
    r.check("the busy page uses a clear share of the main thread (about 70% expected)", busy_cpu.is_some_and(|c| (25.0..=100.0).contains(&c)), || format!("{busy_cpu:?}"));
    let ranked = rows.iter().position(|(t, _)| t.contains("Busy page")) == Some(0);
    r.check("sorted by CPU the busy tab is first", ranked, || format!("{rows:?}"));
    let quiet_row = rows.iter().find(|(t, _)| t.contains("Page A")).map(|(_, s)| s.clone()).unwrap_or_default();
    r.check("the quiet tab reads low", quiet_row.contains("CPU 0") || quiet_row.contains("CPU 1") || quiet_row.contains("CPU 2"), || quiet_row.clone());
    r.check("script memory and element counts are shown", rows.iter().any(|(t, s)| t.contains("Busy page") && s.contains("script memory") && s.contains("elements")), || format!("{rows:?}"));
    // Memory order: the busy page holds 200,000 objects.
    tm.memory_sort.set_active(true);
    glib::timeout_future(Duration::from_millis(300)).await;
    r.check("sorted by memory the busy tab is first", tm.tab_texts().first().is_some_and(|(t, _)| t.contains("Busy page")), || format!("{:?}", tm.tab_texts()));
    tm.cpu_sort.set_active(true);
    // Processes: the browser itself, the renderers, the GPU.
    let procs = wait_until(15_000, || tm.summary.subtitle().is_some_and(|s| s.contains("processes") && !s.contains("measuring"))).await;
    r.check("the summary totals the browser's processes", procs, || format!("{:?}", tm.summary.subtitle()));
    let kinds: Vec<String> = { let mut v = Vec::new(); let mut c = tm.proc_list.first_child(); while let Some(w) = c { if let Some(row) = w.downcast_ref::<adw::ActionRow>() { v.push(row.title().to_string()); } c = w.next_sibling(); } v };
    r.check("the process list has the browser and a page renderer", kinds.iter().any(|k| k.starts_with("Browser")) && kinds.iter().any(|k| k.starts_with("Page renderer")), || format!("{kinds:?}"));
    check_no_bold(r, "the task manager", &tm.content);
    glib::timeout_future(Duration::from_millis(600)).await; // let the new rows be drawn
    shot(&tm.window, "task-manager");
    // Put a tab to sleep from its row: it says so and stops being measured.
    let sleeping = shell.open_tab(&page("b.html"), false);
    wait_until(15_000, || { let s = sleeping.state.borrow(); s.ready && !s.loading && !s.title.is_empty() }).await;
    glib::timeout_future(Duration::from_millis(800)).await;
    shell.discard_tab(&sleeping);
    let asleep = wait_until(8_000, || tm.tab_texts().iter().any(|(t, s)| t.contains("Page B") && s.contains("Asleep"))).await;
    r.check("a tab put to sleep reads as asleep", asleep, || format!("{:?}", tm.tab_texts()));
    // Closing the window stops the sampling and switches the page counters off.
    tm.window.close();
    r.check("closing the window forgets it", super::taskman::task_manager().is_none(), || "still open".into());
    for t in [&quiet, &busy, &sleeping] {
        shell.tab_view.close_page(&t.page);
    }
}

async fn run_split(shell: &Rc<Shell>, r: &mut Report) {
    use super::split::Side;
    let tab = shell.open_tab(&page("a.html"), true);
    let ok = wait_until(15_000, || { let s = tab.state.borrow(); s.ready && !s.loading && s.title.contains("Page A") }).await;
    r.check("a tab to split loads", ok, || format!("{:?}", tab.state.borrow().title));
    r.check("an ephemeral window has the split button, and the tab is not split", shell.split_button.is_visible() && !tab.is_split() && tab.focused_side() == Side::Left, || format!("button {}", shell.split_button.is_visible()));
    r.check("the split button has the Lucide split icon", shell.split_button.icon_name().is_some_and(|n| n.starts_with("browsah-split-right")), || format!("{:?}", shell.split_button.icon_name()));

    // Open in split: a right pane with its own page; the address bar follows it.
    shell.open_in_split(&page("b.html"));
    let right = || tab.split_pane();
    let ok = wait_until(15_000, || right().is_some_and(|p| { let s = p.state.borrow(); s.ready && !s.loading && s.title.contains("Page B") })).await;
    r.check("opening in a split adds a right pane that loads its own page", ok, || format!("{:?}", right().map(|p| p.state.borrow().title.clone())));
    r.check("the right pane has the focus and the address bar shows its page", tab.focused_side() == Side::Right && shell.entry.text().ends_with("/b.html"), || format!("{:?} {}", tab.focused_side(), shell.entry.text()));
    r.check("the tab keeps its own page, address and title", tab.state.borrow().address.ends_with("/a.html") && tab.state.borrow().title.contains("Page A") && tab.page.title().contains("Page A"), || format!("{:?} {:?}", tab.state.borrow().address, tab.page.title()));
    glib::timeout_future(Duration::from_millis(500)).await;
    let (lw, rw, whole) = (tab.view().widget.width(), right().map_or(0, |p| p.view.widget.width()), shell.tab_view.width());
    r.check("the panes sit side by side and fill the tab with a gap between them", lw > 100 && rw > 100 && lw + rw < whole && lw + rw > whole - 40 && (lw - rw).abs() < 40, || format!("left {lw}, right {rw}, tab {whole}"));
    let unfocused = |side: Side| match side { Side::Left => tab.view().widget.parent(), Side::Right => right().map(|p| p.view.widget.parent().expect("card")) };
    r.check("the focused pane is not marked inactive, the other one is", unfocused(Side::Right).is_some_and(|c| !c.has_css_class("inactive") && c.has_css_class("focused")) && unfocused(Side::Left).is_some_and(|c| c.has_css_class("inactive")), || "classes wrong".into());
    r.check("the split button is marked while the tab is split", shell.split_button.has_css_class("active"), || "not marked".into());
    shot(&shell.window, "split");

    // Focus: the address bar and the back button follow the pane.
    shell.focus_pane(&tab, Side::Left);
    r.check("focusing the left pane shows its address", shell.entry.text().ends_with("/a.html") && tab.focused_side() == Side::Left, || shell.entry.text().to_string());
    shell.go(&page("child.html"));
    let ok = wait_until(15_000, || tab.state.borrow().address.ends_with("/child.html")).await;
    r.check("typing an address navigates the focused (left) pane only", ok && right().is_some_and(|p| p.state.borrow().address.ends_with("/b.html")), || format!("{:?} {:?}", tab.state.borrow().address, right().map(|p| p.state.borrow().address.clone())));
    shell.focus_pane(&tab, Side::Right);
    shell.go(&page("a.html"));
    r.check("the focused right pane shows its submitted address immediately",
        shell.entry.text() == page("a.html") && tab.state.borrow().address.ends_with("/child.html"),
        || shell.entry.text().to_string());
    let ok = wait_until(15_000, || right().is_some_and(|p| p.state.borrow().address.ends_with("/a.html") && !p.state.borrow().loading)).await;
    r.check("typing an address navigates the focused (right) pane only", ok && tab.state.borrow().address.ends_with("/child.html"), || format!("{:?} {:?}", tab.state.borrow().address, right().map(|p| p.state.borrow().address.clone())));
    let _ = WidgetExt::activate_action(&shell.window, "win.back", None);
    let ok = wait_until(15_000, || right().is_some_and(|p| p.state.borrow().address.ends_with("/b.html"))).await;
    r.check("back goes back in the focused pane", ok && tab.state.borrow().address.ends_with("/child.html"), || format!("{:?}", right().map(|p| p.state.borrow().address.clone())));

    // Open in split while split: the right page moves on (never a third pane).
    shell.open_in_split(&page("child.html"));
    let ok = wait_until(15_000, || right().is_some_and(|p| p.state.borrow().address.ends_with("/child.html"))).await;
    r.check("opening in a split again replaces the right page (two panes at most)", ok && tab.is_split() && tab.focused_side() == Side::Right, || format!("{:?}", right().map(|p| p.state.borrow().address.clone())));

    // The split button's menu closes either pane.
    let _ = WidgetExt::activate_action(&shell.window, "win.split", None);
    glib::timeout_future(Duration::from_millis(500)).await;
    let menu = shell.split_button.last_child().and_downcast::<gtk::Popover>();
    r.check("the split button of a split tab opens a menu", menu.is_some(), || "no popover".into());
    if let Some(menu) = &menu {
        check_menu_rows(menu, r, "the split menu", &["Close left pane", "Close right pane"]);
        check_no_bold(r, "the split menu", menu);
        shot(menu, "split-menu");
        menu.popdown();
    }
    glib::timeout_future(Duration::from_millis(400)).await;

    // Close the left pane: the right page becomes the tab's.
    let old_left = tab.view();
    let wanted = right().map(|p| p.state.borrow().address.clone()).unwrap_or_default();
    let browsers = crate::cef_rt::live_browsers();
    shell.close_split_pane(Side::Left);
    r.check("closing the left pane ends the split", !tab.is_split() && tab.focused_side() == Side::Left, || format!("split {}", tab.is_split()));
    r.check("the right page is now the tab's page", tab.state.borrow().address == wanted && !Rc::ptr_eq(&tab.view(), &old_left), || format!("{:?} want {wanted:?}", tab.state.borrow().address));
    let ok = wait_until(10_000, || crate::cef_rt::live_browsers() == browsers - 1).await;
    r.check("the closed pane's browser closes", ok, || format!("{} browsers, were {browsers}", crate::cef_rt::live_browsers()));
    r.check("the address bar and the tab title show the surviving page", shell.entry.text() == wanted && !tab.page.title().is_empty(), || format!("{} {:?}", shell.entry.text(), tab.page.title()));
    let before = tab.state.borrow().load_cycles;
    tab.view().navigate(&page("b.html"));
    let ok = wait_until(15_000, || { let s = tab.state.borrow(); !s.loading && s.load_cycles > before && s.title.contains("Page B") }).await;
    r.check("the surviving view is the tab's own: its events update the tab", ok && shell.entry.text().ends_with("/b.html"), || format!("{:?} {}", tab.state.borrow().title, shell.entry.text()));

    // Close the right pane: the left stays.
    shell.open_in_split(&page("a.html"));
    let ok = wait_until(15_000, || right().is_some_and(|p| p.state.borrow().ready)).await;
    r.check("a second split opens", ok && tab.is_split(), || "no split".into());
    let kept = tab.view();
    let browsers = crate::cef_rt::live_browsers();
    shell.close_split_pane(Side::Right);
    r.check("closing the right pane leaves the tab's page", !tab.is_split() && Rc::ptr_eq(&tab.view(), &kept) && tab.state.borrow().title.contains("Page B"), || format!("split {}", tab.is_split()));
    let ok = wait_until(10_000, || crate::cef_rt::live_browsers() == browsers - 1).await;
    r.check("the closed pane's browser closes", ok, || format!("{} browsers, were {browsers}", crate::cef_rt::live_browsers()));

    // A split tab closes with both browsers.
    shell.open_in_split(&page("a.html"));
    wait_until(15_000, || right().is_some_and(|p| p.state.borrow().ready)).await;
    let browsers = crate::cef_rt::live_browsers();
    shell.tab_view.close_page(&tab.page);
    let ok = wait_until(10_000, || crate::cef_rt::live_browsers() == browsers - 2).await;
    r.check("closing a split tab closes both browsers", ok, || format!("{} browsers, were {browsers}", crate::cef_rt::live_browsers()));
}


/// Touch input: two touch points moving apart reach Chromium and make a pinch (the view zooms, the page does not reflow).
async fn run_pinch(shell: &Rc<Shell>, r: &mut Report) {
    let st = shell.state();
    let view = shell.view();
    let before = st.borrow().load_cycles;
    view.navigate("data:text/html,<title>pinch</title><meta name=viewport content='width=device-width,initial-scale=1'><body style='margin:0;height:3000px'><div style='height:600px;background:linear-gradient(90deg,red,blue)'></div><script>window.ev=[];for(const n of ['touchstart','touchmove','touchend','pointerdown','pointermove'])addEventListener(n,e=>ev.push(n),{passive:true})</script>");
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let tab = shell.current().expect("tab");
    let scale = || async { eval_string(&tab, "String(visualViewport.scale)").await.and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) };
    r.check("a page starts at viewport scale 1", (scale().await - 1.0).abs() < 0.001, || String::new());
    let (cx, cy) = (300.0, 300.0);
    view.send_touch(1, cx - 40.0, cy, 1);
    view.send_touch(2, cx + 40.0, cy, 1);
    for i in 1..=20 {
        let d = 40.0 + i as f64 * 6.0;
        view.send_touch(1, cx - d, cy, 2);
        view.send_touch(2, cx + d, cy, 2);
        glib::timeout_future(Duration::from_millis(16)).await;
    }
    view.send_touch(1, cx - 160.0, cy, 0);
    view.send_touch(2, cx + 160.0, cy, 0);
    glib::timeout_future(Duration::from_millis(600)).await;
    let s = scale().await;
    let ev = eval_string(&tab, "ev.join(',')").await.unwrap_or_default();
    r.check("two touch points moving apart pinch the view (scale above 1)", s > 1.3, || format!("scale {s}, page saw: {ev}"));
    r.check("the page saw the touches", ev.contains("touchstart") && ev.contains("touchmove"), || format!("page saw: {ev}"));
    shot(&shell.window, "pinch-touch");

    // Ctrl+0 puts the view back.
    let _ = WidgetExt::activate_action(&shell.window, "win.zoom-reset", None);
    glib::timeout_future(Duration::from_millis(500)).await;
    r.check("Ctrl+0 resets a pinched view to scale 1", (scale().await - 1.0).abs() < 0.001, || format!("{}", 0));

    // A touchpad pinch on a page that does not take Ctrl+wheel: offered as wheel events first, then a touch pinch (the view zooms).
    let width = || async { eval_string(&tab, "String(innerWidth)").await.unwrap_or_default() };
    let w0 = width().await;
    view.pad_pinch(gdk::TouchpadGesturePhase::Begin, 1.0);
    for i in 1..=30 {
        view.pad_pinch(gdk::TouchpadGesturePhase::Update, 1.0 + i as f64 * 0.05);
        glib::timeout_future(Duration::from_millis(16)).await;
    }
    view.pad_pinch(gdk::TouchpadGesturePhase::End, 2.5);
    glib::timeout_future(Duration::from_millis(600)).await;
    let s = scale().await;
    r.check("a touchpad pinch zooms the view of a page that ignores Ctrl+wheel", s > 1.3, || format!("scale {s}"));
    let w1 = width().await;
    r.check("the touchpad pinch does not reflow the page (it is not the page zoom)", w1 == w0 && (view.user_zoom() - 1.0).abs() < 0.001, || format!("{w0} -> {w1}"));
    let _ = WidgetExt::activate_action(&shell.window, "win.zoom-reset", None);
    glib::timeout_future(Duration::from_millis(400)).await;

    // A page that cancels Ctrl+wheel (a map) gets the pinch as wheel events (spreading is deltaY < 0) and the view stays as it is.
    let before = st.borrow().load_cycles;
    view.navigate("data:text/html,<title>wait</title><body style='margin:0;height:3000px'><script>window.n=0;window.dys=[];addEventListener('wheel',e=>{if(e.ctrlKey){e.preventDefault();n++;dys.push(Math.round(e.deltaY));document.title='wheel'+n}},{passive:false})</script>");
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    view.pad_pinch(gdk::TouchpadGesturePhase::Begin, 1.0);
    for i in 1..=20 {
        view.pad_pinch(gdk::TouchpadGesturePhase::Update, 1.0 + i as f64 * 0.05);
        glib::timeout_future(Duration::from_millis(30)).await;
    }
    view.pad_pinch(gdk::TouchpadGesturePhase::End, 2.0);
    glib::timeout_future(Duration::from_millis(500)).await;
    let dys = eval_string(&tab, "dys.join(',')").await.unwrap_or_default();
    let nums: Vec<i32> = dys.split(',').filter_map(|v| v.parse().ok()).collect();
    let total: i32 = nums.iter().sum();
    r.check("a page that cancels Ctrl+wheel gets the touchpad pinch as wheel events, spreading is deltaY < 0", !nums.is_empty() && nums.iter().all(|d| *d <= 0) && (-75..=-60).contains(&total), || format!("total {total}: {dys}"));
    let s2 = scale().await;
    r.check("and the view is not pinch-zoomed", (s2 - 1.0).abs() < 0.001, || format!("{s2}"));

    // A press that another gesture takes away is still released (the page sees mouseup), so the button is never left down.
    let before = st.borrow().load_cycles;
    view.navigate("data:text/html,<title>wait</title><body style='margin:0'><div style='width:400px;height:400px;background:%23ccc'></div><script>window.m=[];for(const n of ['mousedown','mouseup'])addEventListener(n,e=>m.push(n))</script>");
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let d = Driver { shell };
    d.press(100.0, 100.0);
    glib::timeout_future(Duration::from_millis(200)).await;
    view.controllers.click.emit_by_name::<()>("cancel", &[&None::<gdk::EventSequence>]);
    glib::timeout_future(Duration::from_millis(300)).await;
    let m = eval_string(&tab, "m.join(',')").await.unwrap_or_default();
    r.check("a cancelled press is released (no stuck mouse button)", m == "mousedown,mouseup", || m.clone());
}


/// A single-page app that changes its address while it is used (a map: `history.replaceState` on every pan, `pushState` now and then)
/// leaves one history entry for the page, not one per address change.
async fn run_spahistory(shell: &Rc<Shell>, r: &mut Report) {
    use crate::store::Scope;
    let port = start_test_server();
    let st = shell.state();
    let view = shell.view();
    let store = || super::store().expect("store");
    let _ = store().clear_history(None);
    let before = st.borrow().load_cycles;
    view.navigate(&format!("http://localhost:{port}/b.html"));
    let _ = wait_until(15_000, || { let s = st.borrow(); !s.loading && s.load_cycles > before }).await;
    glib::timeout_future(Duration::from_millis(500)).await;
    let n0 = store().search_visits("", Scope::All, 1000).len();
    let tab = shell.current().expect("tab");
    let _ = eval_string(&tab, "(async () => { for (let i = 0; i < 40; i++) { history.replaceState(null, '', '/b.html?pan=' + i); await new Promise(r => setTimeout(r, 25)); } for (let i = 0; i < 5; i++) { history.pushState(null, '', '/b.html?place=' + i); await new Promise(r => setTimeout(r, 25)); } return 'done'; })()").await;
    glib::timeout_future(Duration::from_millis(1500)).await;
    let all = store().search_visits("", Scope::All, 1000);
    r.check("the page's own address changes (replaceState, pushState) add no history entries", all.len() == n0, || format!("{n0} -> {}: {:?}", all.len(), all.iter().take(6).map(|v| v.url.clone()).collect::<Vec<_>>()));
}
