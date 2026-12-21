//! A watch on the GTK main loop: "Not Responding" (and "runs slow") means the thread that draws the window and answers the
//! compositor's pings was busy for seconds. A beat on the main loop every 100 ms, and a helper thread that notices when the
//! beat stops, so the journal says how long the loop was blocked and what the thread was doing (running, or waiting in which
//! system call) while it was. `browsah log` shows it. docs/research/2026-11-21-slow-start.md.

use gtk::glib;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A stall shorter than this is not worth a line.
const REPORT_AFTER: Duration = Duration::from_millis(750);
/// While the loop stays blocked, look at the thread again this often (a long stall can move from one wait to another).
const SAMPLE_EVERY: u64 = 1000;

/// What the watcher should do about one look at the beat (times are milliseconds since the watch started).
#[derive(Debug, PartialEq)]
enum Event {
    /// The loop has just been seen blocked for `ms`: take the first look and log it.
    Blocked { ms: u64 },
    /// Still blocked after `ms` in total: look again.
    Still { ms: u64 },
    /// The loop ran again after being blocked for `ms` (from its last beat before the stall to its first after).
    Recovered { ms: u64 },
}

/// The pure part of the watcher: when did the current stall begin, and when is the next look due.
#[derive(Default)]
struct Tracker {
    /// The last beat before the current stall, while one is under way.
    since: Option<u64>,
    next_look: u64,
}

impl Tracker {
    /// `now`: the watcher's clock; `last`: the loop's latest beat.
    fn observe(&mut self, now: u64, last: u64) -> Option<Event> {
        if now.saturating_sub(last) >= REPORT_AFTER.as_millis() as u64 {
            match self.since {
                None => {
                    self.since = Some(last);
                    self.next_look = now + SAMPLE_EVERY;
                    Some(Event::Blocked { ms: now - last })
                }
                Some(since) if now >= self.next_look => {
                    self.next_look = now + SAMPLE_EVERY;
                    Some(Event::Still { ms: now - since })
                }
                Some(_) => None,
            }
        } else {
            // `last` is the first beat after the stall: the stall lasted from the beat before it to this one.
            self.since.take().map(|since| Event::Recovered { ms: last.saturating_sub(since) })
        }
    }
}

/// Start watching the calling (GTK main) thread. Not for tests and benchmarks.
pub(super) fn watch_main_loop() {
    let Ok(me) = std::fs::read_link("/proc/thread-self") else { return };
    let thread_dir = std::path::Path::new("/proc").join(me);
    let origin = Instant::now();
    let beat = Arc::new(AtomicU64::new(0));
    let b = beat.clone();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        b.store(origin.elapsed().as_millis() as u64, Ordering::Relaxed);
        glib::ControlFlow::Continue
    });
    let _ = std::thread::Builder::new().name("stall-watch".into()).spawn(move || {
        let mut tracker = Tracker::default();
        // What the thread was waiting in during this stall, one entry per change (the part before the pressure figures).
        let mut waits: Vec<String> = Vec::new();
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let now = origin.elapsed().as_millis() as u64;
            match tracker.observe(now, beat.load(Ordering::Relaxed)) {
                Some(Event::Blocked { ms }) => {
                    let look = describe(&thread_dir);
                    crate::log_warn!("the main loop has not run for {ms}ms: {look}");
                    waits = vec![wait_of(&look).to_owned()];
                }
                Some(Event::Still { ms }) => {
                    let look = describe(&thread_dir);
                    if waits.last().is_none_or(|w| w != wait_of(&look)) && waits.len() < 8 {
                        waits.push(wait_of(&look).to_owned());
                        crate::log_warn!("the main loop is still blocked after {ms}ms: {look}");
                    }
                }
                Some(Event::Recovered { ms }) => {
                    crate::log_warn!("the main loop is running again after being blocked for {ms}ms (it waited in: {}; {})", waits.join(" -> "), pressure());
                    waits.clear();
                }
                None => {}
            }
        }
    });
}

/// The thread's state and system call and what it sleeps in, without the machine-wide pressure figures that follow.
fn wait_of(look: &str) -> &str {
    look.split("; pressure").next().unwrap_or(look)
}

/// What the thread is doing now: its scheduler state and the system call it is in (a futex is a lock or a wait on another thread).
fn describe(dir: &std::path::Path) -> String {
    let stat = std::fs::read_to_string(dir.join("stat")).unwrap_or_default();
    let state = stat.rsplit(')').next().and_then(|r| r.split_whitespace().next()).unwrap_or("?");
    let syscall = std::fs::read_to_string(dir.join("syscall")).unwrap_or_default();
    let wchan = std::fs::read_to_string(dir.join("wchan")).unwrap_or_default();
    let call = syscall.split_whitespace().next().unwrap_or("?");
    format!("state {state} ({}), system call {call}, waiting in {}; {}", match state { "R" => "running", "S" => "sleeping", "D" => "disk wait", _ => "other" }, wchan.trim(), pressure())
}

/// The machine's stall pressure (percent of the last 10 s in which some task waited for the CPU, memory or the disk). A freeze of the
/// whole process with the main thread asleep in `poll` is the machine, not our code: this says whether it was short of one of them.
fn pressure() -> String {
    let one = |what: &str| {
        std::fs::read_to_string(format!("/proc/pressure/{what}")).ok().and_then(|t| t.lines().find(|l| l.starts_with("some")).and_then(|l| l.split_whitespace().find_map(|w| w.strip_prefix("avg10=")).map(str::to_owned))).unwrap_or_else(|| "?".into())
    };
    format!("pressure (some, 10 s): cpu {}%, memory {}%, io {}%", one("cpu"), one("memory"), one("io"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_gap_is_not_a_stall() {
        let mut t = Tracker::default();
        assert_eq!(t.observe(1000, 900), None);
        assert_eq!(t.observe(1250, 1200), None);
    }

    #[test]
    fn a_long_stall_is_reported_once_sampled_each_second_and_timed_from_the_last_beat() {
        let mut t = Tracker::default();
        assert_eq!(t.observe(10_000, 10_000), None);
        // The loop's last beat was at 10_000; the watcher looks every 250 ms.
        assert_eq!(t.observe(10_500, 10_000), None, "under the threshold");
        assert_eq!(t.observe(10_850, 10_000), Some(Event::Blocked { ms: 850 }));
        assert_eq!(t.observe(11_100, 10_000), None, "not yet time to look again");
        assert_eq!(t.observe(11_850, 10_000), Some(Event::Still { ms: 1850 }));
        assert_eq!(t.observe(12_100, 10_000), None);
        assert_eq!(t.observe(12_850, 10_000), Some(Event::Still { ms: 2850 }));
        // It ran again: beat at 23_900 (a 13.9 s stall), seen 100 ms later.
        assert_eq!(t.observe(24_000, 23_900), Some(Event::Recovered { ms: 13_900 }));
        assert_eq!(t.observe(24_250, 24_200), None, "back to normal, nothing more to say");
    }

    #[test]
    fn a_second_stall_starts_fresh() {
        let mut t = Tracker::default();
        assert_eq!(t.observe(1000, 100), Some(Event::Blocked { ms: 900 }));
        assert_eq!(t.observe(1500, 1450), Some(Event::Recovered { ms: 1350 }));
        assert_eq!(t.observe(5000, 4000), Some(Event::Blocked { ms: 1000 }));
    }

    #[test]
    fn the_wait_is_compared_without_the_pressure_figures() {
        assert_eq!(wait_of("state D (disk wait), system call 18, waiting in __lock_buffer; pressure (some, 10 s): cpu 0.00%"), "state D (disk wait), system call 18, waiting in __lock_buffer");
        assert_eq!(wait_of("no pressure here"), "no pressure here");
    }
}
