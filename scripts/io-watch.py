#!/usr/bin/env python3
"""Who is using the disk when browsah freezes?  Run it in a terminal while you work:

    scripts/io-watch.py                # prints a block whenever tasks stalled on I/O for >= 200 ms in the last second
    scripts/io-watch.py --all          # one line per second, always
    scripts/io-watch.py --threshold 500 --interval 1

Each block has the time (the same clock as `browsah log`, so match it to the "main loop has not run" line), the I/O stall time (PSI
"some"/"full" in that second), the disk's write rate and queue, the top writers of the last few seconds (per process; your own processes
only, others need root) and every thread in disk wait (state D) with the kernel function it sleeps in. Browsah's own processes are named by
Chromium type (browser, network service, gpu...), and its GTK thread is marked.  Stdlib only; reads /proc, needs no root."""
import argparse, collections, os, sys, time

def read(p):
    try:
        with open(p) as f: return f.read()
    except OSError: return ""

def psi():
    out = {}
    for line in read("/proc/pressure/io").splitlines():
        kind, *rest = line.split()
        out[kind] = int(dict(x.split("=") for x in rest)["total"])  # microseconds since boot
    return out

def disk(dev):
    for line in read("/proc/diskstats").splitlines():
        f = line.split()
        if f[2] == dev: return dict(w=int(f[7]), sec=int(f[9]), wms=int(f[10]), inflight=int(f[11]))
    return None

def root_dev():
    st = os.stat("/"); major, minor = os.major(st.st_dev), os.minor(st.st_dev)
    for line in read("/proc/diskstats").splitlines():
        f = line.split()
        if int(f[0]) == major and int(f[1]) == minor: return f[2]
    return "nvme0n1"

def label(pid, comm):
    cmd = read(f"/proc/{pid}/cmdline").split("\0")
    if cmd and "browsah" in os.path.basename(cmd[0]) or comm == "browsah" or cmd[:1] == ["/proc/self/exe"]:
        typ = next((a.split("=", 1)[1] for a in cmd if a.startswith("--type=")), "browser")
        if typ == "utility": typ += ":" + next((a.split("=", 1)[1] for a in cmd if a.startswith("--utility-sub-type=")), "?").split(".")[-1]
        prof = next((a.split("=", 1)[1] for a in cmd if a.startswith("--profile=")), "")
        return f"browsah {typ}{' ' + prof if prof else ''} ({pid})"
    return f"{comm} ({pid})"

def writers():
    res = {}
    for d in os.listdir("/proc"):
        if not d.isdigit(): continue
        io = read(f"/proc/{d}/io")
        if not io: continue
        v = dict(l.split(": ") for l in io.splitlines() if ": " in l)
        comm = read(f"/proc/{d}/comm").strip()
        res[d] = (int(v.get("write_bytes", 0)), int(v.get("syscw", 0)), comm)
    return res

def dstate():
    out = []
    for d in os.listdir("/proc"):
        if not d.isdigit(): continue
        try: tasks = os.listdir(f"/proc/{d}/task")
        except OSError: continue
        for t in tasks:
            st = read(f"/proc/{d}/task/{t}/stat")
            if ") D " in st:
                comm = st[st.index("(") + 1: st.rindex(")")]
                wchan = read(f"/proc/{d}/task/{t}/wchan").strip() or "?"
                owner = label(d, read(f"/proc/{d}/comm").strip()) if d != "2" else "kernel"
                out.append(f"{'GTK main thread of ' if t == d and 'browsah' in owner else ''}{owner} thread '{comm}' in {wchan}")
    return out

ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
ap.add_argument("--interval", type=float, default=1.0)
ap.add_argument("--threshold", type=int, default=200, help="print a block when tasks stalled on I/O for at least this many ms in one interval")
ap.add_argument("--all", action="store_true", help="print a line every interval, stalled or not")
ap.add_argument("--seconds", type=float, default=0, help="stop after this long (default: until Ctrl-C)")
a = ap.parse_args()
dev = root_dev(); prev_psi, prev_disk, prev_w = psi(), disk(dev), writers()
history = collections.deque(maxlen=5)  # (time, {label: bytes written}) of the last seconds
end = time.time() + a.seconds if a.seconds else None
print(f"io-watch: watching {dev}, interval {a.interval}s, threshold {a.threshold} ms of I/O stall ({'all samples' if a.all else 'stalls only'}); Ctrl-C to stop", flush=True)
try:
    while end is None or time.time() < end:
        time.sleep(a.interval)
        now = time.time(); p, dk, w = psi(), disk(dev), writers()
        some = (p["some"] - prev_psi["some"]) / 1000; full = (p.get("full", 0) - prev_psi.get("full", 0)) / 1000
        mb = (dk["sec"] - prev_disk["sec"]) * 512 / 1e6 / a.interval; iops = (dk["w"] - prev_disk["w"]) / a.interval
        delta = collections.Counter()
        for pid, (b, sc, comm) in w.items():
            if pid in prev_w and b > prev_w[pid][0]: delta[label(pid, comm)] += b - prev_w[pid][0]
        history.append((now, delta))
        stamp = time.strftime("%H:%M:%S", time.localtime(now))
        line = f"{stamp} io stall some {some:6.0f} ms full {full:6.0f} ms | disk write {mb:7.1f} MB/s {iops:6.0f}/s queue {dk['inflight']}"
        if a.all or some >= a.threshold:
            print(line, flush=True)
            if some >= a.threshold:
                total = collections.Counter()
                for _, d in history: total.update(d)
                print(f"    top writers, last {len(history)} s (own processes only):", flush=True)
                for name, b in total.most_common(5): print(f"      {b / 1e6:8.1f} MB  {name}", flush=True)
                ds = dstate()
                print(f"    {len(ds)} thread(s) in disk wait:" + ("" if ds else " none (the stall ended before this sample)"), flush=True)
                for s in ds[:8]: print(f"      {s}", flush=True)
        prev_psi, prev_disk, prev_w = p, dk, w
except KeyboardInterrupt:
    pass
