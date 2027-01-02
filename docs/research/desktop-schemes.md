# Which schemes go to the desktop (2027-01-02)

**Question.** `routing.desktop_schemes` listed the schemes to hand to the desktop; anything else was blocked. Is that the right way round?

**Decision** (the user's). No. The schemes browsah can show are a small known set (`router::OWN_SCHEMES`); every other scheme goes
to the desktop's handler (`router::desktop_scheme`). `routing.desktop_schemes` and `BROWSAH_ALLOW_SCHEMES` are removed (old files
that still have the key load; release builds ignore unknown keys).

- A routing rule with `open: block` still stops a scheme. Other actions are not applied to a page's navigation to such an address.
- New tabs and popups for such an address are cancelled before they are made.
- `ftp:` is no longer on browsah's list (Chromium cannot show it).

**Accepted cost.** There is no prompt and no user-gesture requirement: any page, or a frame inside it, can start any installed
application that registers a scheme. Chrome asks first; browsah does not.

**Handlers** (same day). `routing.scheme_handlers` turns a scheme into a web address, so `mailto:` can open a Gmail web app.
Found on the way: `nav::resolve` read `mailto:a@b.c` as a host name (`https://mailto:a@b.c`); `Gio.File` rewrites `mailto:a@b.c` to
`mailto:///a@b.c` (checked with `/usr/bin/python3` and `gi` on this machine) and keeps an encoded `https` address as it is, so a
second process rewrites before forwarding; a link that started browsah skipped the router. The Gmail address
(`?extsrc=mailto&url=%s`) is the one Gmail has used for `registerProtocolHandler`; **not checked against a signed-in Gmail**, and the
desktop registration was not tried on a real desktop.

**Not covered.** The context menu's *Open in new tab* on a link of a scheme with no handler is expected to hand it over but leave a
blank tab (read from the code, not tried).

**Checked** on this machine (2027-01-02): `scripts/test unit` for `router::`, `docs_`, `example`, `docsite`, `fullconfig`,
`desktop_entry`, `nav::` and `ctxmenu::` all pass; the `routing` self-test section passes 27 of 28, including a page's and another
application's mail link arriving in a web app. The one failure (the address bar's second click) also happens without this change.
The self-test does not go through the desktop or start browsah from closed, so launcher registration and the cold-start path are
untested, as is Gmail itself.
