# CEF 158 crashes on a page that offers "Sign in with Google" (FedCM)

Date: 2026-12-20. Machine: x86_64, AMD GPU, GNOME Wayland, browsah 0.11.1 system install with the dray-cef 158.0.6 codec runtime
([codec-options.md](codec-options.md)). Found after upgrading the codec runtime from Karere 156.0.26 to 158.0.6.

## Symptom

Opening a page crashed browsah (not the page: the whole profile process). Relaunching crashed again about 3 s after start, because the
selected tab is restored. The kernel log showed `CrBrowserMain[...]: segfault at 8 ... in libcef.so` at the same code offset every time;
there was no browsah log line and no core dump (`ulimit -c` 0). It was first blamed on H.264; it is not a codec problem.

## Measured

- A clean profile (no Google account) did not crash on the same page, on the 158 runtime or the 156 one, nor on a 1080p H.264/AAC MP4.
- A copy of the real profile's *browser state* (`cef/Default` without the caches: cookies, local storage, preferences, ~43 MB) did crash,
  every time, on the 158 runtime. The same copy ran 40 s without a crash on the Karere 156.0.26 runtime and on the bundled CEF 156.0.28.
  The tab list, workspaces and the 1Password extension alone did not crash.
- `gdb` backtrace of `CrBrowserMain` (null `this`, `rdi` = 0, symbols from the exported names): `IdentityDialogController::TrySetAccountView()`
  called from `IdentityDialogController::ShowAccountsDialog(...)`. That is FedCM, the browser's own account chooser for "Sign in with
  Google" (Stack Overflow offers it). With a Google account signed in, the page's request reaches the chooser; a windowless browser has no
  view for it and 158 dereferences null (156 does not get as far).
- Starting the copy with `--disable-features=FedCm` (`chromium.flags`): no crash in 45 s, with the same state, on the 158 runtime.

## Fix

`cef_rt::with_default_flags` always adds `FedCm` to `--disable-features` (merged into the user's own list, once). After the change the
same copy ran 45 s on the 158 runtime with the rebuilt binary and no flag in the configuration; `scripts/test unit cef_rt::` passes (8).
Pages that offer "Sign in with Google" use their own button flow instead.

## Not established

Whether stock (official) CEF 158 crashes the same way: only dray-cef's build was run. Whether other 157+ dialogs without a view
(payment, permission prompts of other kinds) have the same problem. The checks were on one machine, with synthetic launch, not interactive use.

## Reproduce

Copy a profile's `cef/Default` (minus `Cache`, `Code Cache`, `Service Worker`, `IndexedDB`, `Shared Dictionary`, `GPUCache`) into a temporary
`XDG_DATA_HOME`, put `LD_LIBRARY_PATH` first on the codec runtime, run `gdb -batch -ex run -ex bt --args browsah --profile=ID`.
