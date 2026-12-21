# A 13 s freeze on closing a tab: the main thread waiting on the disk

Date: 2026-12-21. Machine: x86_64, GNOME Wayland, ext4 on LVM on NVMe (root 89 % full), browsah 0.11.2 system install.

## Symptom

After upgrading, closing a tab froze the window for several seconds and GNOME showed "not responding". The journal had one stall line
(`app::stall`, 847 ms) but the watcher logged the *first* look only and printed a meaningless duration on recovery ("about 34 ms more than
it should"). From the timestamps the real stall was 22:24:01 to 22:24:14, about 13 s.

## Measured

- Journal, last 30 days: nearly every stall line has the GTK thread in `D` (disk wait), mostly `pwrite64` waiting in ext4's journal or buffer
  code (`do_get_write_access`, `__wait_on_buffer`, `__lock_buffer`) with I/O pressure 22 to 92 %; a few are page faults
  (`system call -1`, `folio_wait_bit_common`) under memory pressure; one 11 s stall at 06:15 had no I/O or memory pressure and the thread
  asleep in `poll` (probably suspend/resume, not checked).
- The 22:24 stall began as the tab closed (`save_now` rewrites every tab row, deletes screenshots) and 30 s after `system-install` started
  copying about 1.7 GB into `/opt`. No kernel messages (hung task, NVMe, ext4) for any of the stall windows.
- The history database is not the problem: 1.8 MB, 2564 visits, indexed; the history search, favicon prune, closed-tab and tab-list queries
  take 0.04 to 0.3 ms each on a copy. WAL with `synchronous=NORMAL`; the WAL is 4.2 MB.
- Browsah is not a heavy writer: in the 9 minutes after start its processes wrote about 75 MB (main process 52 MB, network service 22 MB);
  the GTK thread itself wrote 2.4 MB in 2074 `write` calls. Most of it is Chromium's threads.
- An outside load alone did not reproduce it: copying the 566 MB codec runtime and `sync` (4.1 s) while timing a small SQLite commit and a
  small file create and delete every 20 ms gave a worst case of 64 ms.

## Not established

What else was using the disk at 22:24:01, and whether browsah's own writes started the contention or only waited in it. Nothing recorded it.

## What changed

- `app/stall.rs`: the watcher now keeps the start of the stall, looks at the thread again every second while it lasts (a long stall can move
  from one wait to another) and, when the loop runs again, logs the real duration and the waits it went through. Tested with the pure
  `Tracker` (`scripts/test unit app::stall::`) and live by stopping a throwaway profile for 4 s with `SIGSTOP`: "blocked for 4212ms".
  The sampling while blocked is covered by the unit tests only (`SIGSTOP` stops the watcher too).
- `scripts/io-watch.py`: run it in a terminal; it prints, when tasks stalled on I/O for 200 ms or more in a second, the top writers
  (own processes only), the disk's write rate and queue and every thread in disk wait with its kernel wait. Tested against a 566 MB copy
  (named the copy as the top writer, 596 MB/s). Root tools for the next freeze: `sudo ext4slower-bpfcc 100` (process and file of each slow
  ext4 operation), `sudo offcputime-bpfcc -p <pid> -m 500000` (stacks where it sleeps), `sudo biosnoop-bpfcc` (device latency).

## Next

Catch a freeze with `io-watch.py` (and `ext4slower`) running. If another program is the top writer, the fix is to stop doing disk writes on
the GTK thread (a writer thread for the store and the screenshot clean-up); if it is Chromium or browsah, reduce what a close writes.
