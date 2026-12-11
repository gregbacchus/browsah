//! Applying tab sweeping rules to a workspace's tabs: measuring use, checking for unsaved form input and
//! playing media, then closing or discarding the tabs the rules fire for. The model is in
//! `crate::sweep`.

use super::{gio, glib, now_secs, shell_of, tab_title, Shell, Tab};
use super::view::BrowserView;
use crate::sweep::Action;
use adw::prelude::*;
use std::rc::Rc;
use std::time::Duration;

thread_local! {
    /// When each closed workspace was last swept by this process (unix seconds).
    static LAST_BACKGROUND: std::cell::RefCell<std::collections::HashMap<String, i64>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Sweep the remembered tabs of every workspace that has sweeping rules and no open window, if its
/// interval has passed (`force`: regardless). Returns what was swept. The same rules as for an open
/// window; there is nothing to protect because the pages are not running.
pub(super) fn background_sweep(profile: &crate::profile::Profile, app_file: &std::path::Path, force: bool) -> Vec<String> {
    let Some(store) = super::store() else { return Vec::new() };
    let now = now_secs();
    let mut all = Vec::new();
    for ws in crate::sweep::workspaces_with_sweeping(profile, app_file) {
        if super::windows().iter().any(|s| s.workspace.as_ref().is_some_and(|w| w.id == ws.id)) {
            continue; // an open window sweeps its own tabs
        }
        let interval = crate::sweep::Sweeper::from_config(&crate::sweep::effective_sweep(profile, &ws, app_file), None).map(|s| s.interval_secs).unwrap_or(300);
        let due = LAST_BACKGROUND.with(|l| l.borrow().get(&ws.id).is_none_or(|last| now - last >= interval));
        if !(force || due) {
            continue;
        }
        LAST_BACKGROUND.with(|l| l.borrow_mut().insert(ws.id.clone(), now));
        let notes = crate::sweep::sweep_stored(profile, &ws, &store, app_file, now, true);
        if !notes.is_empty() {
            if let Some(s) = super::windows().first() {
                s.toast(&format!("Swept {} unused tab{} in workspace {}", notes.len(), if notes.len() == 1 { "" } else { "s" }, ws.display_name()));
            }
            all.extend(notes.into_iter().map(|n| format!("{}: {n}", ws.id)));
        }
    }
    if !all.is_empty() {
        crate::log_info!("background sweep of closed workspaces: {all:?}");
    }
    all
}

/// Sweep closed workspaces soon after start-up (tabs that went idle while the browser was closed) and
/// then every minute (each workspace on its own interval).
pub(super) fn start_background_sweeping(profile: crate::profile::Profile, app_file: std::path::PathBuf) {
    let (p1, f1) = (profile.clone(), app_file.clone());
    glib::timeout_add_seconds_local_once(8, move || {
        background_sweep(&p1, &f1, false);
    });
    glib::timeout_add_seconds_local(60, move || {
        background_sweep(&profile, &app_file, false);
        glib::ControlFlow::Continue
    });
}

/// The page's own record of where the person typed: set up in every frame as it starts loading (`on_load_start`). Only real
/// keyboard, paste and input-method input counts (`isTrusted`): a value a script put in a box is not the person's work. It keeps
/// the elements typed into (not their text); submitting or resetting a form clears it, and a new page starts again empty.
pub(super) const INPUT_HOOK: &str = r#"(() => {
  if (window.__browsahInputHook) return;
  window.__browsahInputHook = true;
  window.__browsahTyped = [];
  addEventListener('input', e => {
    if (!e.isTrusted || !(e.target instanceof Element)) return;
    if (!window.__browsahTyped.some(r => r.deref() === e.target)) window.__browsahTyped.push(new WeakRef(e.target));
    if (window.__browsahTyped.length > 50) window.__browsahTyped.shift();
  }, true);
  for (const name of ['submit', 'reset']) addEventListener(name, () => { window.__browsahTyped = []; }, true);
})()"#;

/// Read the page's form state. Only text the person actually typed counts as unsaved (see `INPUT_HOOK`).
const PROBE: &str = r#"(() => {
  const dirtyField = (e) => {
    if (e.tagName === 'TEXTAREA') return e.value !== e.defaultValue;
    if (e.tagName === 'SELECT') return [...e.options].some(o => o.selected !== o.defaultSelected);
    if (e.tagName === 'INPUT') {
      const t = (e.type || 'text').toLowerCase();
      if (t === 'checkbox' || t === 'radio') return e.checked !== e.defaultChecked;
      if (['hidden', 'submit', 'button', 'reset', 'image', 'file', 'range', 'color'].includes(t)) return false;
      return e.value !== e.defaultValue;
    }
    return e.isContentEditable && (e.textContent || '').trim().length > 0;
  };
  // Only what the person typed into counts, and only while it still holds something: not a box a script filled in, not an editor
  // whose text was there to begin with.
  const typed = (window.__browsahTyped || []).map(r => r.deref()).some(el => el && el.isConnected && dirtyField(el));
  return { typed, used: navigator.userActivation.hasBeenActive };
})()"#;

/// Playback can continue while a player is muted or waiting for more data. An active Media Session
/// also covers players that declare playback without putting a media element into the document.
const PLAYBACK_PROBE: &str = r#"(() => {
  if (navigator.mediaSession?.playbackState === 'playing') return true;
  const active = root => {
    for (const media of root.querySelectorAll('video, audio')) {
      if (!media.paused && !media.ended && !media.error &&
          (media.srcObject || media.currentSrc || media.networkState === HTMLMediaElement.NETWORK_LOADING)) return true;
    }
    for (const element of root.querySelectorAll('*')) {
      if (element.shadowRoot && active(element.shadowRoot)) return true;
    }
    return false;
  };
  return active(document);
})()"#;

pub(super) fn probe_page(view: &BrowserView) -> (i32, i32) {
    let state = view.cdp_eval(PROBE);
    // Inspect registrations without firing the event. Side-effect checks prevent a page's own
    // `getEventListeners` from running cleanup if it shadows the DevTools helper.
    let listeners = view.cdp_inspect("!!getEventListeners(window).beforeunload?.length");
    (state, listeners)
}

/// How long a probe has to answer before the tab is treated as unknown (and so left alone).
const PROBE_WAIT: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FormState {
    Clean,
    Edited,
    LeaveHandler,
}

/// Read both DevTools results. A failed inspection of an interacted-with page leaves it protected.
pub(super) fn take_probe(view: &BrowserView, (state, listeners): (i32, i32)) -> Option<FormState> {
    let state = view.take_cdp_result(state);
    let listeners = view.take_cdp_result(listeners);
    let (true, state) = state? else { return None };
    let listeners = listeners.as_ref().and_then(|(ok, json)| ok.then_some(json.as_str()));
    parse_probe(&state, listeners)
}

fn parse_probe(state: &str, listeners: Option<&str>) -> Option<FormState> {
    let state: serde_json::Value = serde_json::from_str(state).ok()?;
    if state.get("exceptionDetails").is_some() {
        return None;
    }
    let p = state.get("result")?.get("value")?;
    let typed = p.get("typed")?.as_bool()?;
    let beforeunload = if !typed && p.get("used")?.as_bool()? {
        let listeners: serde_json::Value = serde_json::from_str(listeners?).ok()?;
        if listeners.get("exceptionDetails").is_some() {
            return None;
        }
        listeners.get("result")?.get("value")?.as_bool()?
    } else {
        false
    };
    Some(if typed { FormState::Edited } else if beforeunload { FormState::LeaveHandler } else { FormState::Clean })
}

struct SweepCandidate {
    tab: Rc<Tab>,
    view: Rc<BrowserView>,
    document_generation: u64,
    probe: Option<(i32, i32)>,
}

impl Shell {
    /// Start the periodic check. It ticks every 30 seconds and runs the rules when their interval has passed, so a change of
    /// rules, interval or `sleep_tabs_after` (a configuration reload) takes effect without reopening the window.
    pub(super) fn start_sweeping(self: &Rc<Self>) {
        self.watch_style_for_status_icons();
        let window = self.window.downgrade();
        glib::timeout_add_seconds_local(30, move || match window.upgrade().and_then(|w| shell_of(&w)) {
            Some(s) => {
                let interval = s.sweeper.borrow().as_ref().map(|r| r.interval_secs);
                let now = now_secs();
                if interval.is_some_and(|i| now - s.last_pass.get() >= i) {
                    s.note_use(now);
                    s.sweep_now();
                }
                s.refresh_swept(); // tabs age out of the list
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    /// Note the use of the tab being looked at: the selected tab of the active window, and more if
    /// something was typed or clicked since last time.
    fn note_use(&self, now: i64) {
        if !self.window.is_active() {
            return;
        }
        let Some(tab) = self.current() else { return };
        let mut u = tab.usage.borrow_mut();
        u.record(now, 0.2);
        let input = tab.view().input_events();
        if input != tab.input_seen.get() {
            tab.input_seen.set(input);
            u.record(now, 0.3);
        }
    }

    /// Check only background tabs for unsaved work and playback. Tabs whose probe does not answer are left alone.
    pub fn sweep_now(self: &Rc<Self>) {
        if self.sweeper.borrow().is_none() {
            return;
        }
        self.last_pass.set(now_secs());
        let selected = self.tab_view.selected_page();
        let candidates = self.tabs().into_iter().filter(|t| selected.as_ref() != Some(&t.page) && !t.parked.get() && !t.is_split()).map(|tab| {
            let view = tab.view();
            let document_generation = view.document_generation();
            let probe = (!view.is_dormant()).then(|| {
                let ids = probe_page(&view);
                view.probe_playback(ids.0, PLAYBACK_PROBE);
                ids
            });
            SweepCandidate { tab, view, document_generation, probe }
        }).collect();
        let window = self.window.downgrade();
        glib::timeout_add_local_once(PROBE_WAIT, move || {
            if let Some(s) = window.upgrade().and_then(|w| shell_of(&w)) {
                s.finish_sweep(candidates);
            }
        });
    }

    fn finish_sweep(self: &Rc<Self>, candidates: Vec<SweepCandidate>) {
        let Some(sweeper) = self.sweeper.borrow().clone() else { return };
        crate::log_debug!("sweep pass in {:?}: {} candidate tab(s), {} rule(s)", self.workspace_id(), candidates.len(), sweeper.rules.len());
        let now = now_secs();
        let mut notes = Vec::new();
        let mut closed = 0;
        let mut discarded = 0;
        for SweepCandidate { tab, view, document_generation, probe } in candidates {
            let form = probe.and_then(|ids| take_probe(&view, ids));
            let playback = probe.and_then(|ids| view.take_playback_probe(ids.0));
            // Selection, ownership and the view can all change while waiting for results.
            if self.tab_view.selected_page().as_ref() == Some(&tab.page)
                || tab.parked.get() || tab.is_split() || !Rc::ptr_eq(&view, &tab.view())
                || self.tab_for_page(&tab.page).is_none() || view.document_generation() != document_generation
            {
                continue;
            }
            if let Some(form) = form {
                tab.dirty.set(form == FormState::Edited);
            }
            let has_leave_handler = form == Some(FormState::LeaveHandler);
            let capturing = view.is_capturing_media();
            if let Some(playing) = playback {
                tab.playing.set(playing || capturing);
            } else if capturing {
                tab.playing.set(true);
            }
            self.mark_tab(&tab);
            let unknown = !view.is_dormant() && (form.is_none() || playback.is_none());
            let protected = tab.dirty.get() || has_leave_handler || tab.playing.get() || tab.state.borrow().loading || unknown;
            let url = tab.state.borrow().address.clone();
            if protected {
                if crate::log::enabled(crate::log::Level::Debug) {
                    let why = if tab.dirty.get() {
                        "unsaved typing in a form"
                    } else if has_leave_handler {
                        "the page has a beforeunload listener"
                    } else if capturing {
                        "capturing media"
                    } else if tab.playing.get() {
                        "playing media"
                    } else if tab.state.borrow().loading {
                        "still loading"
                    } else {
                        "probe gave no answer"
                    };
                    crate::log_debug!("sweep keeps {url}: {why}");
                }
                continue;
            }
            // The last tab of a workspace is never closed (the selected tab is safe anyway; this makes it explicit).
            if self.tabs.borrow().len() <= 1 {
                crate::log_debug!("sweep keeps {url}: the last tab of the window");
                continue;
            }
            let usage = tab.usage.borrow().clone();
            let Some(rule) = sweeper.decide(&url, &usage, now, tab.created.get(), tab.is_pinned()) else {
                if crate::log::enabled(crate::log::Level::Debug) {
                    crate::log_debug!("sweep keeps {url}: no rule fires ({})", sweeper.explain(&url, &usage, now, tab.created.get(), tab.is_pinned()));
                }
                continue;
            };
            let idle = crate::sweep::short_duration(now - usage.last_used().unwrap_or(tab.created.get()));
            crate::log_info!(
                "sweep {:?}: rule {:?} {:?} {url} (title {:?}, idle {idle}, score {:.2}, pinned {}, {}; rules loaded: {})",
                self.workspace_id(),
                rule.name,
                rule.action,
                tab.state.borrow().title,
                rule.score_of(&usage, now),
                tab.is_pinned(),
                if tab.view().is_dormant() { "already asleep" } else { "awake" },
                sweeper.rules.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ")
            );
            match rule.action {
                Action::Close => {
                    *self.pending_close_reason.borrow_mut() = Some(format!("sweep:{}", rule.name));
                    self.tab_view.close_page(&tab.page);
                    *self.pending_close_reason.borrow_mut() = None;
                    closed += 1;
                    notes.push(format!("closed {url} ({})", rule.name));
                }
                Action::Discard => {
                    if !tab.view().is_dormant() {
                        self.discard_tab(&tab);
                        // Automatic sleeping (`sleep_tabs_after`) is quiet: only the rules the person wrote announce themselves.
                        if rule.name != crate::sweep::SLEEP_RULE {
                            discarded += 1;
                        }
                        notes.push(format!("discarded {url} ({})", rule.name));
                    }
                }
            }
        }
        if closed + discarded > 0 {
            let mut parts = Vec::new();
            if closed > 0 {
                parts.push(format!("closed {closed} unused tab{}", if closed == 1 { "" } else { "s" }));
            }
            if discarded > 0 {
                parts.push(format!("put {discarded} to sleep"));
            }
            self.toast(&format!("Swept: {} (Ctrl+Shift+T brings closed tabs back)", parts.join(", ")));
        }
        self.refresh_swept();
        crate::log_info!("sweep pass in {:?} done: {} closed, {} put to sleep, notes {notes:?}", self.workspace_id(), closed, discarded);
        *self.last_sweep.borrow_mut() = notes;
        self.sweeps_done.set(self.sweeps_done.get() + 1);
        self.schedule_save();
    }

    /// Forget what the sweep observed about the document that just went away.
    pub(super) fn clear_sweep_status(&self, tab: &Rc<Tab>) {
        let was_dirty = tab.dirty.replace(false);
        let was_playing = tab.playing.replace(false);
        if was_dirty || was_playing {
            self.mark_tab(tab);
        }
    }

    /// Show unsaved input (a pen) or playing media (a speaker). A leave handler alone gives no evidence of edits. The indicator is
    /// activatable so that hovering it shows its own tooltip (an inert indicator gives the tab's) and clicking it says why.
    pub(super) fn mark_tab(&self, tab: &Rc<Tab>) {
        let lucide = |icon: &crate::icons::Icon| gio::ThemedIcon::new(&self.chrome_icon_name(icon));
        if tab.dirty.get() {
            tab.page.set_indicator_icon(Some(&lucide(&crate::icons::PEN_LINE)));
            tab.page.set_indicator_tooltip("Unsaved typing in a form: this tab will not be swept");
            tab.page.set_indicator_activatable(true);
        } else if tab.playing.get() {
            tab.page.set_indicator_icon(Some(&lucide(&crate::icons::VOLUME_2)));
            tab.page.set_indicator_tooltip("Media active: this tab will not be swept");
            tab.page.set_indicator_activatable(true);
        } else if tab.group.get() != 0 {
            // A group's tab in the bar: the arrow that says it opens a list (a click anywhere on the tab does too).
            tab.page.set_indicator_icon(Some(&lucide(&crate::icons::CHEVRON_DOWN)));
            tab.page.set_indicator_tooltip("Tabs in this group");
            tab.page.set_indicator_activatable(true);
        } else {
            tab.page.set_indicator_icon(None::<&gio::Icon>);
            tab.page.set_indicator_tooltip("");
            tab.page.set_indicator_activatable(false);
        }
    }

    /// Keep the status icons right when the style changes (they are named for the style).
    pub(super) fn watch_style_for_status_icons(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        crate::icons::on_style_change(move || {
            if let Some(s) = weak.upgrade() {
                for t in s.tabs() {
                    s.mark_tab(&t);
                }
            }
        });
    }

    /// Free a tab's page but keep the tab: its last frame is saved as a screenshot, its browser is
    /// closed, and a sleeping view takes its place until it is shown again.
    pub(super) fn discard_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        use super::view::BrowserView;
        if tab.is_split() {
            crate::log_info!("tab not put to sleep: it is split into two panes");
            return;
        }
        let mut url = tab.state.borrow().address.clone();
        if url.is_empty() {
            url = tab.first_url.borrow().clone(); // the page had not reported an address yet
        }
        if url.is_empty() || url == "about:blank" {
            // A sleeping tab comes back from its address: with none it would wake blank, so a blank tab stays as it is.
            crate::log_info!("tab not put to sleep: it has no address (title {:?}, workspace {:?})", tab.state.borrow().title, self.workspace_id());
            return;
        }
        crate::log_info!("tab put to sleep: {url:?} (title {:?}, workspace {:?})", tab.state.borrow().title, self.workspace_id());
        self.snapshot_with(tab, true);
        let cell: Rc<std::cell::OnceCell<std::rc::Weak<Tab>>> = Rc::new(std::cell::OnceCell::new());
        let _ = cell.set(Rc::downgrade(tab));
        let shot = self.screenshot_path(tab.uid);
        self.prepare_storage();
        let new = BrowserView::new_dormant(gtk::prelude::WidgetExt::display(&self.window), self.mode.get(), self.backing, self.frame_rate.get(), &url, shot.as_deref(), self.event_closure(&cell));
        new.set_workspace(self.workspace_id().map(str::to_owned));
        new.set_popup_policy(self.popup_policy);
        self.apply_view_settings(&new);
        tab.keep_browser_history();
        let old = tab.view();
        tab.holder.prepend(&new.widget);
        tab.holder.remove(&old.widget);
        *tab.view.borrow_mut() = new;
        old.retire();
        {
            let mut s = tab.state.borrow_mut();
            s.ready = false;
            s.loading = false;
            s.can_back = false; // the new browser has one entry (the saved lists stand in for the rest)
            s.can_forward = false;
        }
        tab.page.set_title(&tab_title(&tab.state.borrow()));
        self.clear_sweep_status(tab);
        self.refresh_tab_icon(tab);
    }

    /// What the last sweep did (the self-test).
    pub fn last_sweep_notes(&self) -> Vec<String> {
        self.last_sweep.borrow().clone()
    }

    pub fn sweeps_done(&self) -> u32 {
        self.sweeps_done.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_answers_are_read_from_the_devtools_result() {
        let used = r#"{"result":{"type":"object","value":{"typed":false,"used":true}}}"#;
        let listener = r#"{"result":{"type":"boolean","value":true}}"#;
        assert_eq!(parse_probe(used, Some(listener)), Some(FormState::LeaveHandler));
        let unused = r#"{"result":{"type":"object","value":{"typed":false,"used":false}}}"#;
        assert_eq!(parse_probe(unused, Some(listener)), Some(FormState::Clean));
        // An exception in the page or anything unexpected: no answer, so the tab is left alone.
        let exception = r#"{"result":{"type":"object","subtype":"error"},"exceptionDetails":{}}"#;
        assert_eq!(parse_probe(used, Some(exception)), None);
        let thrown_value = r#"{"result":{"type":"boolean","value":false},"exceptionDetails":{}}"#;
        assert_eq!(parse_probe(used, Some(thrown_value)), None);
        assert_eq!(parse_probe(used, None), None);
        assert_eq!(parse_probe(exception, None), None);
        assert_eq!(parse_probe("not json at all {", None), None);
    }
}
