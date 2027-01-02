//! URL routing: where a link goes.
//!
//! Every link the browser is asked to open goes through the router: links handed over by other
//! applications, links clicked in a page, and (if a rule asks for it) typed addresses. The router
//! looks at the address, where the request came from, what kind of navigation it is and how it asks
//! to be opened, and answers with an action: carry on as usual, open in a workspace, open in an
//! ephemeral window, hand to the desktop, hand to another profile, or block.
//!
//! Rules are written under `routing:` in the application file (`config.yaml`), a profile's
//! `profile.yaml` and a workspace's `workspace.yaml`; see docs/config/routing.md. The first rule that
//! matches wins; a workspace's rules are tried first (for tabs in that workspace), then the
//! profile's, then the application's.
//!
//! The router is a pure function of immutable data, so it can answer on CEF's thread; the
//! `browsah route test` command exercises it without starting a browser.

use crate::profile::{Profile, DEFAULT_ID};
use crate::workspace::{scope_matches, Workspace};
use serde::Deserialize;
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, RwLock};

// ---- the request and the answer ---------------------------------------------------------------

/// Where a request came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Another application (the desktop handed us the link).
    External,
    /// A tab of this browser, in a workspace (`None`: an ephemeral window).
    Tab(Option<String>),
}

/// What sort of navigation it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A link handed over by another application.
    External,
    /// A link clicked in a page (a user gesture, not a form post, not a redirect).
    Link,
    /// An address typed in the address bar or opened from a bookmark: anything else the browser
    /// itself navigates to.
    Typed,
}

/// How the page asked to open it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// In the same tab (an ordinary link).
    SameTab,
    /// In a new tab (`target="_blank"`, a middle click, `Ctrl`+click).
    NewTab,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    pub source: Source,
    pub kind: Kind,
    pub target: Target,
}

/// What to do with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Carry on as if there were no routing (a navigation proceeds where it is; an external link
    /// opens as a tab in the active window).
    Allow,
    Block,
    /// A window with no workspace.
    Ephemeral,
    /// The desktop's handler for the address. Only for schemes other than http and https (a web
    /// link would come straight back here).
    System,
    Workspace(String),
    /// A web app of the profile: a new window, a new tab or its existing window, by the app's `multiple_windows` and
    /// `multiple_tabs`. Only for addresses inside the app's scope (a rule for one outside it is skipped).
    App(String),
    /// A modal over the window the link came from (the active window for an external link): a page to
    /// view and close, with a button to move it to the workspace the router would choose.
    Modal,
    /// Another profile (and optionally one of its workspaces).
    Profile { profile: String, workspace: Option<String> },
}

impl Action {
    /// Parse the `open:` text of a rule.
    pub fn parse(text: &str) -> Result<Action, String> {
        let t = text.trim();
        match t {
            "allow" | "current" => Ok(Action::Allow),
            "block" => Ok(Action::Block),
            "ephemeral" => Ok(Action::Ephemeral),
            "modal" => Ok(Action::Modal),
            "system" => Ok(Action::System),
            _ => {
                if let Some(id) = t.strip_prefix("workspace:") {
                    if crate::profile::valid_id(id) {
                        return Ok(Action::Workspace(id.to_owned()));
                    }
                } else if let Some(id) = t.strip_prefix("app:") {
                    if crate::profile::valid_id(id) {
                        return Ok(Action::App(id.to_owned()));
                    }
                } else if let Some(rest) = t.strip_prefix("profile:") {
                    let (profile, workspace) = match rest.split_once('/') {
                        Some((p, w)) => (p, w.strip_prefix("workspace:")),
                        None => (rest, None),
                    };
                    let ws_ok = workspace.is_none_or(crate::profile::valid_id) && !(rest.contains('/') && workspace.is_none());
                    if crate::profile::valid_id(profile) && ws_ok {
                        return Ok(Action::Profile { profile: profile.to_owned(), workspace: workspace.map(str::to_owned) });
                    }
                }
                Err(format!("unknown action {text:?} (use allow, block, ephemeral, modal, system, workspace:<id>, app:<id>, profile:<id> or profile:<id>/workspace:<id>)"))
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Action::Allow => "carry on as usual (allow)".into(),
            Action::Block => "block".into(),
            Action::Ephemeral => "open in an ephemeral window".into(),
            Action::Modal => "open as a modal".into(),
            Action::System => "hand to the desktop".into(),
            Action::Workspace(w) => format!("open in workspace {w:?}"),
            Action::App(a) => format!("open in web app {a:?}"),
            Action::Profile { profile, workspace: None } => format!("open in profile {profile:?}"),
            Action::Profile { profile, workspace: Some(w) } => format!("open in profile {profile:?}, workspace {w:?}"),
        }
    }
}

/// The answer, with the rule that gave it (for `route test`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: Action,
    /// Which rule matched: layer, position in that layer (from 1) and its name.
    pub rule: Option<(String, usize, Option<String>)>,
}

// ---- recognising a sign-in started by another application ---------------------------------------

/// Percent-decode a query component (`+` is a space).
fn query_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() + 0 && bytes.get(i + 1..i + 3).is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(b'?'));
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The `key=value` pairs of a URL's query.
fn query_pairs(url: &str) -> Vec<(String, String)> {
    let Some((_, rest)) = url.split_once('?') else { return Vec::new() };
    let query = rest.split('#').next().unwrap_or("");
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (query_decode(k), query_decode(v)),
            None => (query_decode(p), String::new()),
        })
        .collect()
}

/// The `key=value` pairs of a URL's fragment (`#a=b&c=d`), for pages that keep their arguments there.
fn fragment_pairs(url: &str) -> Vec<(String, String)> {
    let Some((_, frag)) = url.split_once('#') else { return Vec::new() };
    frag.trim_start_matches(['?', '!'])
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (query_decode(k), query_decode(v)),
            None => (query_decode(p), String::new()),
        })
        .collect()
}

/// Teams' own Safe Links page: `.../evergreen-assets/safelinks/<n>/atp-safelinks.html`, on its CDN (`statics.teams.cdn.office.net`,
/// now `teams.public.onecdn.static.microsoft`). Teams sends people through it to have the address checked, and it then goes on to
/// the real address by script, not by an HTTP redirect.
pub fn is_teams_safelink_page(url: &str) -> bool {
    let Some(rest) = url.split_once("://").map(|(_, r)| r) else { return false };
    let host = crate::cookies::host_of(url);
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let path = path.find('/').map(|i| path[i..].to_lowercase()).unwrap_or_default();
    path.ends_with("/atp-safelinks.html") && path.contains("/safelinks/") && [".office.net", ".microsoft", ".microsoft.com"].iter().any(|d| host.ends_with(d))
}

/// A page that sends the browser on to the address it was given (by script, so the move is not an HTTP redirect): the move away from
/// it is judged as a clicked link, since to the person it was one.
pub fn is_interstitial(url: &str) -> bool {
    is_teams_safelink_page(url)
}

/// Does `url` look like a Safe Link (whether or not its destination can be read)? For the log.
pub fn looks_like_safelink(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("safelinks") || lower.contains("atp-safelinks")
}

/// The destination of a Teams Safe Links page: its `url` argument, in the query or in the fragment; failing that, the first web
/// address among the arguments that is not Microsoft's own click-through endpoint (`.../api/atp/...`).
fn teams_safelink_target(url: &str) -> Option<String> {
    let mut pairs = query_pairs(url);
    pairs.extend(fragment_pairs(url));
    let web = |v: &str| v.starts_with("http://") || v.starts_with("https://");
    if let Some((_, v)) = pairs.iter().find(|(k, v)| k.eq_ignore_ascii_case("url") && web(v)) {
        return Some(v.clone());
    }
    pairs.iter().find(|(_, v)| web(v) && !v.to_lowercase().contains("/api/atp/")).map(|(_, v)| v.clone())
}

/// Is `url` an address that another application (a command-line tool, a desktop app) opens in the
/// browser to sign in? Two shapes are recognised:
/// - OAuth: a web address whose query has a `redirect_uri` (or `redirect_url`) that points back to the
///   machine, either a loopback address (`http://localhost:PORT/...`, `127.0.0.1`, `[::1]`) or an
///   application's own scheme (`myapp://...`), and also a `client_id`, `response_type` or
///   `code_challenge` (so an ordinary link that happens to carry a redirect is not caught);
/// - device sign-in: a path containing `device` and a `user_code`.
/// This is a heuristic: it only looks at the address.
///
/// See also `sign_in_callback_scheme`.
pub fn looks_like_app_sign_in(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !matches!(scheme.to_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let path = rest.split(['?', '#']).next().unwrap_or("").to_lowercase();
    let pairs = query_pairs(url);
    let has = |k: &str| pairs.iter().any(|(key, v)| key == k && !v.is_empty());
    if has("user_code") && path.contains("device") {
        return true;
    }
    let redirect = pairs.iter().find(|(k, v)| (k == "redirect_uri" || k == "redirect_url") && !v.is_empty()).map(|(_, v)| v.as_str());
    let Some(redirect) = redirect else { return false };
    let marker = has("client_id") || has("response_type") || has("code_challenge");
    let target_is_local = match redirect.split_once("://") {
        Some((s, rest)) if matches!(s.to_lowercase().as_str(), "http" | "https") => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            let host = if host.starts_with('[') { host.split(']').next().unwrap_or("").trim_start_matches('[') } else { host.split(':').next().unwrap_or("") };
            host.eq_ignore_ascii_case("localhost") || host == "::1" || host.starts_with("127.")
        }
        // An application's own scheme (also the `com.example.app:/path` form).
        Some((s, _)) => !s.is_empty(),
        None => redirect.split_once(':').is_some_and(|(s, _)| s.contains('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')),
    };
    marker && target_is_local
}

/// The application's own scheme in a sign-in address's `redirect_uri` (for `myapp://callback`:
/// `myapp`), if it has one. Loopback redirects have none.
pub fn sign_in_callback_scheme(url: &str) -> Option<String> {
    let redirect = query_pairs(url).into_iter().find(|(k, v)| (k == "redirect_uri" || k == "redirect_url") && !v.is_empty())?.1;
    let scheme = redirect.split_once(':')?.0.to_lowercase();
    (!scheme.is_empty() && scheme != "http" && scheme != "https").then_some(scheme)
}

// ---- configuration ----------------------------------------------------------------------------

/// The `routing:` section of a configuration file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
#[cfg_attr(test, serde(deny_unknown_fields))] // tests catch typos in the examples
pub struct RoutingConfig {
    /// What to do with links from other applications when no rule matches (default: open as a tab
    /// in the active window).
    pub external: Option<String>,
    /// What to do with a link from another application that looks like a sign-in (default
    /// `ephemeral`: a window of its own that is forgotten); `allow` turns the detection off.
    pub app_sign_in: Option<String>,
    /// Redirector addresses that carry their destination in a query parameter (see `UnwrapConfig`), besides the known ones.
    pub unwrap: Vec<UnwrapConfig>,
    /// `false` turns off the built-in list of known redirectors (Google, Facebook, Outlook Safe Links...).
    pub unwrap_known: Option<bool>,
    /// Also route where a clicked link's redirects lead (default `false`; see `Router::follow_redirects`).
    pub follow_redirects: Option<bool>,
    /// Schemes (`mailto`) to open as a web address instead of handing them to the desktop: scheme to an `http(s)` address with `%s`
    /// where the whole encoded link goes. A profile's entries override the application's.
    pub scheme_handlers: BTreeMap<String, String>,
    pub rules: Vec<RuleConfig>,
}

/// One `routing.unwrap` entry: addresses (`host` or `host/path`, as for a pinned tab's scope) that are redirectors, and the
/// query parameter(s) that hold the address they send you to.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, serde(deny_unknown_fields))] // tests catch typos in the examples
pub struct UnwrapConfig {
    pub url: Vec<String>,
    pub param: OneOrMany,
}

/// A text, or a list of them.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn list(&self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s.clone()],
            OneOrMany::Many(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, serde(deny_unknown_fields))] // tests catch typos in the examples
pub struct RuleConfig {
    /// Shown by `route test`.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "match")]
    pub matches: MatchConfig,
    /// The action (see `Action::parse`).
    pub open: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
#[cfg_attr(test, serde(deny_unknown_fields))] // tests catch typos in the examples
pub struct MatchConfig {
    /// Address patterns (`host` or `host/path`, see `workspace::scope_matches`); any one matches.
    pub url: Vec<String>,
    /// URL schemes (`mailto`, `zoommtg`); any one matches.
    pub scheme: Vec<String>,
    /// Sources: `external`, `workspace:<id>` or `app:<id>` (a tab of a workspace or a web app), `ephemeral` (a window with
    /// no workspace); any one matches.
    pub from: Vec<String>,
    /// Kinds of navigation; default `link` and `external`.
    pub kind: Vec<Kind>,
    /// How the page asks to open it; default any.
    pub target: Vec<Target>,
    /// `true`: only addresses that look like another application's sign-in; `false`: only ones
    /// that do not (see `looks_like_app_sign_in`). Default: either.
    pub app_sign_in: Option<bool>,
}

/// A source selector in a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FromSel {
    External,
    Ephemeral,
    Workspace(String),
}

#[derive(Debug, Clone)]
struct Rule {
    name: Option<String>,
    urls: Vec<String>,
    schemes: Vec<String>,
    from: Vec<FromSel>,
    kinds: Vec<Kind>,
    targets: Vec<Target>,
    sign_in: Option<bool>,
    action: Action,
}

impl Rule {
    fn compile(cfg: &RuleConfig) -> Result<Rule, String> {
        let from = cfg
            .matches
            .from
            .iter()
            .map(|f| match f.trim() {
                "external" => Ok(FromSel::External),
                "ephemeral" => Ok(FromSel::Ephemeral),
                t => t
                    .strip_prefix("workspace:")
                    .or_else(|| t.strip_prefix("app:"))
                    .filter(|id| crate::profile::valid_id(id))
                    .map(|id| FromSel::Workspace(id.to_owned()))
                    .ok_or_else(|| format!("unknown source {f:?} (use external, ephemeral, workspace:<id> or app:<id>)")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let kinds = if cfg.matches.kind.is_empty() { vec![Kind::Link, Kind::External] } else { cfg.matches.kind.clone() };
        Ok(Rule {
            name: cfg.name.clone(),
            urls: cfg.matches.url.clone(),
            schemes: cfg.matches.scheme.iter().map(|s| s.to_lowercase()).collect(),
            from,
            kinds,
            targets: cfg.matches.target.clone(),
            sign_in: cfg.matches.app_sign_in,
            action: Action::parse(&cfg.open)?,
        })
    }

    /// `None` if the rule matches, else why not.
    fn mismatch(&self, req: &Request) -> Option<&'static str> {
        if !self.kinds.contains(&req.kind) {
            return Some("kind");
        }
        if !self.targets.is_empty() && !self.targets.iter().any(|t| *t == req.target) {
            return Some("target");
        }
        if !self.from.is_empty() {
            let ok = self.from.iter().any(|f| match (f, &req.source) {
                (FromSel::External, Source::External) => true,
                (FromSel::Ephemeral, Source::Tab(None)) => true,
                (FromSel::Workspace(w), Source::Tab(Some(src))) => w == src,
                _ => false,
            });
            if !ok {
                return Some("source");
            }
        }
        if self.sign_in.is_some_and(|want| looks_like_app_sign_in(&req.url) != want) {
            return Some("app_sign_in");
        }
        let scheme = req.url.split_once(':').map(|(s, _)| s.to_lowercase()).unwrap_or_default();
        if !self.schemes.is_empty() && !self.schemes.contains(&scheme) {
            return Some("scheme");
        }
        if !self.urls.is_empty() && !self.urls.iter().any(|p| scope_matches(p, &req.url)) {
            return Some("url");
        }
        None
    }
}

/// All the rules of a profile process.
#[derive(Debug, Clone, Default)]
pub struct Router {
    /// `routing.scheme_handlers`, checked: scheme (lower case) to address template.
    scheme_handlers: BTreeMap<String, String>,
    by_workspace: HashMap<String, Vec<Rule>>,
    /// Each web app's scope (patterns of `workspace::scope_matches`): a rule that opens an app only takes addresses in it.
    app_scopes: HashMap<String, Vec<String>>,
    profile: Vec<Rule>,
    app: Vec<Rule>,
    external: Option<Action>,
    /// What to do with a link that looks like another application's sign-in.
    sign_in: Option<Action>,
    /// A label for the profile layer (`route test` output).
    profile_label: String,
    /// Redirectors written in the configuration, the built-in list switched off, and whether redirects are followed.
    unwrappers: Vec<Unwrapper>,
    no_known_unwrap: bool,
    follow_redirects: bool,
    /// Problems found while loading (invalid rules are skipped).
    pub warnings: Vec<String>,
}

/// Read the `routing:` section of a YAML file (none if the file or section is missing).
fn read_routing(path: &Path, warnings: &mut Vec<String>) -> RoutingConfig {
    let Ok(text) = std::fs::read_to_string(path) else { return RoutingConfig::default() };
    let value: Value = match serde_yaml_ng::from_str(&text) {
        Ok(v) => v,
        Err(_) => return RoutingConfig::default(), // the configuration loader reports bad files
    };
    let Some(section) = value.get("routing") else { return RoutingConfig::default() };
    match serde_yaml_ng::from_value(section.clone()) {
        Ok(r) => r,
        Err(e) => {
            warnings.push(format!("{}: routing: {e}; its rules are ignored", path.display()));
            RoutingConfig::default()
        }
    }
}

fn compile_all(layer: &str, file: &Path, cfg: &RoutingConfig, warnings: &mut Vec<String>) -> Vec<Rule> {
    cfg.rules
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match Rule::compile(r) {
            Ok(rule) => Some(rule),
            Err(e) => {
                warnings.push(format!("{}: {layer} rule {}{}: {e}; skipped", file.display(), i + 1, r.name.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()));
                None
            }
        })
        .collect()
}

impl Router {
    /// Load the rules of the application file and, if given, of a profile and its workspaces.
    pub fn load(app_file: &Path, profile: Option<&Profile>) -> Router {
        let mut router = Router { profile_label: profile.map(|p| p.id.clone()).unwrap_or_default(), ..Router::default() };
        let mut warnings = Vec::new();
        let app_cfg = read_routing(app_file, &mut warnings);
        router.app = compile_all("application", app_file, &app_cfg, &mut warnings);
        add_handlers(&mut router.scheme_handlers, &app_cfg, &mut warnings);
        let mut external = app_cfg.external.clone();
        let mut sign_in = app_cfg.app_sign_in.clone();
        let mut unwrappers: Vec<Unwrapper> = app_cfg.unwrap.iter().map(Unwrapper::from_config).collect();
        let mut unwrap_known = app_cfg.unwrap_known;
        let mut follow = app_cfg.follow_redirects;
        if let Some(p) = profile {
            let file = p.dir.join("profile.yaml");
            let cfg = read_routing(&file, &mut warnings);
            router.profile = compile_all("profile", &file, &cfg, &mut warnings);
            add_handlers(&mut router.scheme_handlers, &cfg, &mut warnings);
            if cfg.external.is_some() {
                external = cfg.external.clone();
            }
            if cfg.app_sign_in.is_some() {
                sign_in = cfg.app_sign_in.clone();
            }
            unwrappers.extend(cfg.unwrap.iter().map(Unwrapper::from_config));
            unwrap_known = cfg.unwrap_known.or(unwrap_known);
            follow = cfg.follow_redirects.or(follow);
            for w in Workspace::list_apps(p) {
                if let Some(app) = &w.config.app {
                    router.app_scopes.insert(w.id.clone(), crate::webapp::route_patterns(app));
                }
            }
            for w in Workspace::list(p).into_iter().chain(Workspace::list_apps(p)) {
                let file = w.config_file();
                let cfg = read_routing(&file, &mut warnings);
                let rules = compile_all(&format!("workspace {}", w.id), &file, &cfg, &mut warnings);
                if !rules.is_empty() {
                    router.by_workspace.insert(w.id.clone(), rules);
                }
            }
        }
        router.unwrappers = unwrappers;
        router.no_known_unwrap = unwrap_known == Some(false);
        router.follow_redirects = follow == Some(true);
        router.external = external.and_then(|e| match Action::parse(&e) {
            Ok(a) => Some(a),
            Err(err) => {
                warnings.push(format!("routing.external: {err}; ignored"));
                None
            }
        });
        router.sign_in = sign_in.and_then(|e| match Action::parse(&e) {
            Ok(a) => Some(a),
            Err(err) => {
                warnings.push(format!("routing.app_sign_in: {err}; ignored"));
                None
            }
        });
        router.warnings = warnings;
        router
    }

    /// Replace a redirector address (`https://www.google.com/url?q=<target>`) by the address it sends you to, so that the
    /// rules judge where the link really goes. Up to three levels deep; an address that is not a redirector comes back as it is.
    pub fn unwrap(&self, url: &str) -> String {
        let mut current = url.to_owned();
        for _ in 0..3 {
            let next = (!self.no_known_unwrap).then(|| builtin_unwrap(&current)).flatten().or_else(|| self.unwrappers.iter().find_map(|u| u.apply(&current)));
            match next {
                Some(n) if n != current => current = n,
                _ => break,
            }
        }
        current
    }

    /// Decide where `req` goes.
    pub fn route(&self, req: &Request) -> Decision {
        self.explain(req).0
    }

    /// Decide, and list how every rule fared (layer, position, name, `matched` or the reason it did not).
    pub fn explain(&self, req: &Request) -> (Decision, Vec<(String, usize, Option<String>, String)>) {
        self.explain_inner(req, false)
    }

    /// The web address the scheme's handler gives for `url`, if it has one.
    pub fn handler_url(&self, url: &str) -> Option<String> {
        let template = self.scheme_handlers.get(&desktop_scheme(url)?)?;
        // As `encodeURIComponent`, which is what a page's `registerProtocolHandler` gets.
        let mut encoded = String::new();
        for b in url.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => encoded.push(b as char),
                _ => encoded.push_str(&format!("%{b:02X}")),
            }
        }
        Some(template.replace("%s", &encoded))
    }

    /// Where the link would go if modals did not exist: what the "move to workspace" button of a modal
    /// asks. Rules that open a modal are skipped.
    pub fn route_ignoring_modal(&self, req: &Request) -> Decision {
        self.explain_inner(req, true).0
    }

    fn explain_inner(&self, req: &Request, skip_modal: bool) -> (Decision, Vec<(String, usize, Option<String>, String)>) {
        let mut trace = Vec::new();
        let mut layers: Vec<(String, &[Rule])> = Vec::new();
        if let Source::Tab(Some(w)) = &req.source {
            if let Some(rules) = self.by_workspace.get(w) {
                layers.push((format!("workspace {w}"), rules));
            }
        }
        let profile_name = if self.profile_label.is_empty() { "profile".to_owned() } else { format!("profile {}", self.profile_label) };
        layers.push((profile_name, &self.profile));
        layers.push(("application".to_owned(), &self.app));
        let mut decision = None;
        for (layer, rules) in layers {
            for (i, rule) in rules.iter().enumerate() {
                if skip_modal && rule.action == Action::Modal {
                    trace.push((layer.clone(), i + 1, rule.name.clone(), "skipped (modal)".to_owned()));
                    continue;
                }
                let outcome = match rule.mismatch(req) {
                    None => match self.app_refusal(&rule.action, req) {
                        Some(why) => format!("no ({why})"),
                        None => "matched".to_owned(),
                    },
                    Some(why) => format!("no ({why})"),
                };
                let matched = outcome == "matched";
                trace.push((layer.clone(), i + 1, rule.name.clone(), outcome));
                if matched && decision.is_none() {
                    decision = Some(Decision { action: rule.action.clone(), rule: Some((layer.clone(), i + 1, rule.name.clone())) });
                }
            }
        }
        // A sign-in another application started: its own window, unless told otherwise.
        let not_modal = |a: Option<Action>| a.filter(|a| !(skip_modal && *a == Action::Modal) && self.app_refusal(a, req).is_none());
        let sign_in_action = not_modal(self.sign_in.clone().or(Some(Action::Ephemeral))).unwrap_or(Action::Allow);
        let decision = decision.or_else(|| {
            (req.kind == Kind::External && sign_in_action != Action::Allow && looks_like_app_sign_in(&req.url))
                .then(|| Decision { action: sign_in_action.clone(), rule: Some(("routing.app_sign_in".into(), 0, None)) })
        });
        let external = not_modal(self.external.clone());
        let decision = decision.unwrap_or_else(|| match (&req.kind, &external) {
            (Kind::External, Some(a)) => Decision { action: a.clone(), rule: Some(("routing.external".into(), 0, None)) },
            _ => Decision { action: Action::Allow, rule: None },
        });
        (decision, trace)
    }

    /// Why an action cannot take the request: it opens a web app and the address is outside that app's scope, or
    /// the link comes from that app itself (it would only open itself again).
    fn app_refusal(&self, action: &Action, req: &Request) -> Option<String> {
        let Action::App(id) = action else { return None };
        if req.source == Source::Tab(Some(id.clone())) {
            return Some(format!("the link is in web app {id:?} already"));
        }
        let scope = self.app_scopes.get(id)?; // an unknown app is reported when the rules load
        (!crate::workspace::in_scope(scope, &req.url)).then(|| format!("outside the scope of web app {id:?}"))
    }

    /// The web apps that rules open (to warn about ones that do not exist).
    pub fn referenced_apps(&self) -> Vec<String> {
        let all = self.by_workspace.values().flatten().chain(self.profile.iter()).chain(self.app.iter()).map(|r| &r.action);
        let mut out: Vec<String> = all.chain([&self.external, &self.sign_in].into_iter().flatten()).filter_map(|a| if let Action::App(id) = a { Some(id.clone()) } else { None }).collect();
        out.sort();
        out.dedup();
        out
    }

    /// Whether a rule that opens `workspace` exists but the workspace does not (for warnings).
    pub fn referenced_workspaces(&self) -> Vec<String> {
        let mut out = Vec::new();
        let all = self.by_workspace.values().flatten().chain(self.profile.iter()).chain(self.app.iter());
        for r in all {
            if let Action::Workspace(w) = &r.action {
                out.push(w.clone());
            }
        }
        for a in [&self.external, &self.sign_in].into_iter().flatten() {
            if let Action::Workspace(w) = a {
                out.push(w.clone());
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

// ---- redirectors: links that wrap their destination -----------------------------------------------------

/// A configured redirector.
#[derive(Debug, Clone)]
struct Unwrapper {
    patterns: Vec<String>,
    params: Vec<String>,
}

impl Unwrapper {
    fn from_config(c: &UnwrapConfig) -> Unwrapper {
        Unwrapper { patterns: c.url.clone(), params: c.param.list() }
    }

    fn apply(&self, url: &str) -> Option<String> {
        if !self.patterns.iter().any(|p| crate::workspace::scope_matches(p, url)) {
            return None;
        }
        first_web_param(url, &self.params)
    }
}

/// The first of `params` in `url`'s query whose value is a web address.
fn first_web_param(url: &str, params: &[impl AsRef<str>]) -> Option<String> {
    first_web_param_with(url, params, false)
}

/// As `first_web_param`; `any_case` ignores the case of the parameter's name (Outlook on the web writes `URL=`).
fn first_web_param_with(url: &str, params: &[impl AsRef<str>], any_case: bool) -> Option<String> {
    let pairs = query_pairs(url);
    let same = |k: &str, p: &str| if any_case { k.eq_ignore_ascii_case(p) } else { k == p };
    params.iter().find_map(|p| pairs.iter().find(|(k, v)| same(k, p.as_ref()) && (v.starts_with("http://") || v.starts_with("https://"))).map(|(_, v)| v.clone()))
}

/// Is `host` one of Google's search sites (`google.com`, `www.google.co.nz`...)?
fn is_google(host: &str) -> bool {
    let h = host.strip_prefix("www.").unwrap_or(host);
    match h.strip_prefix("google.") {
        Some(tld) => !tld.is_empty() && tld.split('.').count() <= 2 && tld.split('.').all(|l| (2..=3).contains(&l.len())),
        None => false,
    }
}

/// The well-known redirectors: addresses that go to a tracking or safety service which then redirects to the real
/// destination, named in the query.
fn builtin_unwrap(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = crate::cookies::host_of(url);
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let path = path.find('/').map(|i| path[i..].to_lowercase()).unwrap_or_default();
    let params: &[&str] = if is_google(&host) && path == "/url" {
        &["q", "url"] // Docs, Gmail, Chat, Calendar and some result pages
    } else if matches!(host.as_str(), "l.facebook.com" | "lm.facebook.com" | "l.messenger.com") && path == "/l.php" {
        &["u"]
    } else if [".safelinks.protection.outlook.com", ".safelinks.protection.office365.us", ".safelinks.protection.partner.outlook.cn"].iter().any(|d| host.ends_with(d)) {
        &["url"] // Outlook Safe Links, in mail (every region and cloud)
    } else if is_teams_safelink_page(url) {
        return teams_safelink_target(url); // Teams' own Safe Links page, which checks the address and then goes on to it
    } else if matches!(host.as_str(), "outlook.office.com" | "outlook.office365.com" | "outlook.live.com" | "outlook.office365.us") && path == "/owa/redir.aspx" {
        return first_web_param_with(url, &["url"], true); // Outlook on the web's own redirect (`URL=`)
    } else if host == "slack-redir.net" && path == "/link" {
        &["url"]
    } else if matches!(host.as_str(), "www.linkedin.com" | "linkedin.com") && matches!(path.as_str(), "/redir/redirect" | "/redir/redirect/" | "/safety/go" | "/safety/go/") {
        &["url"]
    } else if host == "duckduckgo.com" && path.starts_with("/l/") {
        &["uddg"]
    } else if matches!(host.as_str(), "www.youtube.com" | "youtube.com" | "m.youtube.com") && path == "/redirect" {
        &["q"]
    } else {
        return None;
    };
    first_web_param(url, params)
}

// ---- the process-wide router --------------------------------------------------------------------

static CURRENT: RwLock<Option<Arc<Router>>> = RwLock::new(None);

/// Install the router (at start-up and after the configuration is reloaded).
pub fn install(router: Router) {
    if let Ok(mut g) = CURRENT.write() {
        *g = Some(Arc::new(router));
    }
}

/// Replace a redirector address by its destination (see `Router::unwrap`); the known redirectors are handled even before a
/// router is installed.
pub fn unwrap_url(url: &str) -> String {
    let router = CURRENT.read().ok().and_then(|g| g.clone());
    match router {
        Some(r) => r.unwrap(url),
        None => Router::default().unwrap(url),
    }
}

/// Whether redirects of a clicked link are routed as well (`routing.follow_redirects`).
pub fn follow_redirects() -> bool {
    CURRENT.read().ok().and_then(|g| g.clone()).is_some_and(|r| r.follow_redirects)
}

/// Schemes browsah shows itself. An address with any other scheme is for the desktop's handler.
const OWN_SCHEMES: &[&str] = &["http", "https", "file", "about", "data", "blob", "javascript", "chrome", "chrome-extension", "chrome-error", "chrome-untrusted", "devtools", "view-source", "ws", "wss", "filesystem"];

/// The scheme (lower case) of an address the desktop's handler is to open: `None` for one browsah handles, or for no scheme at all.
pub fn desktop_scheme(url: &str) -> Option<String> {
    let scheme = url.split_once(':')?.0.to_lowercase();
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (valid && !OWN_SCHEMES.contains(&scheme.as_str())).then_some(scheme)
}

/// Take the valid entries of a layer's `routing.scheme_handlers` into `into` (later layers win).
fn add_handlers(into: &mut BTreeMap<String, String>, cfg: &RoutingConfig, warnings: &mut Vec<String>) {
    for (scheme, template) in &cfg.scheme_handlers {
        let name = scheme.trim().trim_end_matches(['/', ':']).to_lowercase();
        if desktop_scheme(&format!("{name}:")).as_deref() != Some(name.as_str()) {
            warnings.push(format!("routing.scheme_handlers: {scheme:?} is not a scheme that can be handled (browsah shows it itself, or it is not a scheme); ignored"));
        } else if !(template.starts_with("https://") || template.starts_with("http://")) || !template.contains("%s") {
            warnings.push(format!("routing.scheme_handlers.{name}: {template:?} is not a web address with %s in it; ignored"));
        } else {
            into.insert(name, template.clone());
        }
    }
}

/// The schemes with a handler in any of these configuration files (the launcher entries register them with the desktop).
pub fn handler_schemes(files: &[std::path::PathBuf]) -> Vec<String> {
    let mut handlers = BTreeMap::new();
    for file in files {
        add_handlers(&mut handlers, &read_routing(file, &mut Vec::new()), &mut Vec::new());
    }
    handlers.into_keys().collect()
}

/// The web address `routing.scheme_handlers` gives for `url`, if its scheme has a handler.
pub fn handler_url(url: &str) -> Option<String> {
    CURRENT.read().ok().and_then(|g| g.clone())?.handler_url(url)
}

/// Like `route`, with modal rules skipped (see `Router::route_ignoring_modal`).
pub fn route_ignoring_modal(req: &Request) -> Decision {
    let router = CURRENT.read().ok().and_then(|g| g.clone());
    match router {
        Some(r) => r.route_ignoring_modal(req),
        None => Decision { action: Action::Allow, rule: None },
    }
}

/// The router, from any thread. Without one installed everything is allowed.
pub fn route(req: &Request) -> Decision {
    let router = CURRENT.read().ok().and_then(|g| g.clone());
    match router {
        Some(r) => r.route(req),
        None => Decision { action: Action::Allow, rule: None },
    }
}

// ---- `browsah route test` -----------------------------------------------------------------------

const USAGE: &str = "usage: browsah route test <url> [--profile ID] [--from SOURCE] [--kind KIND] [--target TARGET] [--explain]

  --profile ID    use this profile's rules and workspaces (default: `default_profile` from config.yaml); without either only the application's rules
                  apply (how a link from another application is first judged)
  --from SOURCE   external (default), ephemeral, or workspace:<id> (a link clicked in that workspace)
  --kind KIND     external (default for --from external), link (default otherwise) or typed
  --target TARGET same_tab (default) or new_tab
  --explain       show how every rule fared";

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
        if let Some(v) = a.strip_prefix(&format!("{name}=")) {
            return Some(v.to_owned());
        }
    }
    None
}

/// `browsah route ...`. Returns the exit code.
pub fn cli(args: &[String]) -> i32 {
    if args.first().map(String::as_str) != Some("test") {
        eprintln!("{USAGE}");
        return 2;
    }
    let rest = &args[1..];
    let Some(url) = crate::workspace::first_positional(rest).cloned() else {
        eprintln!("{USAGE}");
        return 2;
    };
    // Without `--profile`, `default_profile` from config.yaml (if set); otherwise the application's rules only.
    let profile = match flag_value(rest, "--profile").or_else(|| crate::profile::configured_default_in(&crate::config::default_path())) {
        Some(id) => match Profile::resolve(&id) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        },
        None => None,
    };
    let from = flag_value(rest, "--from").unwrap_or_else(|| "external".into());
    let source = match from.as_str() {
        "external" => Source::External,
        "ephemeral" => Source::Tab(None),
        f => match f.strip_prefix("workspace:").or_else(|| f.strip_prefix("app:")) {
            Some(w) => Source::Tab(Some(w.to_owned())),
            None => {
                eprintln!("--from: expected external, ephemeral, workspace:<id> or app:<id>, got {f:?}");
                return 2;
            }
        },
    };
    let kind = match flag_value(rest, "--kind").as_deref() {
        None => if source == Source::External { Kind::External } else { Kind::Link },
        Some("external") => Kind::External,
        Some("link") => Kind::Link,
        Some("typed") => Kind::Typed,
        Some(k) => {
            eprintln!("--kind: expected external, link or typed, got {k:?}");
            return 2;
        }
    };
    let target = match flag_value(rest, "--target").as_deref() {
        None | Some("same_tab") => Target::SameTab,
        Some("new_tab") => Target::NewTab,
        Some(t) => {
            eprintln!("--target: expected same_tab or new_tab, got {t:?}");
            return 2;
        }
    };
    let app_file = crate::config::default_path();
    let router = Router::load(&app_file, profile.as_ref());
    for w in &router.warnings {
        eprintln!("warning: {w}");
    }
    if let Some(p) = &profile {
        let known: Vec<String> = Workspace::list(p).into_iter().map(|w| w.id).collect();
        for w in router.referenced_workspaces() {
            if !known.contains(&w) {
                eprintln!("warning: a rule opens workspace {w:?}, which does not exist in profile {:?}", p.id);
            }
        }
        let apps: Vec<String> = Workspace::list_apps(p).into_iter().map(|w| w.id).collect();
        for a in router.referenced_apps() {
            if !apps.contains(&a) {
                eprintln!("warning: a rule opens web app {a:?}, which does not exist in profile {:?}", p.id);
            }
        }
    }
    let unwrapped = router.unwrap(&url);
    let handled = router.handler_url(&unwrapped);
    let effective = handled.clone().unwrap_or_else(|| unwrapped.clone());
    let req = Request { url: effective.clone(), source: source.clone(), kind, target };
    let (decision, trace) = router.explain(&req);
    println!("address:  {url}");
    if unwrapped != url {
        println!("unwrapped: {unwrapped}   (a redirector; the rules judge where it leads)");
    }
    if handled.is_some() {
        println!("handled:  {effective}   (routing.scheme_handlers; the rules judge this address)");
    }
    println!("from:     {from}   kind: {kind:?}   target: {target:?}");
    println!("rules:    {}", match &profile {
        Some(p) => format!("application + profile {:?}{}", p.id, if p.id == DEFAULT_ID { " (default)" } else { "" }),
        None => "application only (no --profile, no default_profile)".to_owned(),
    });
    if rest.iter().any(|a| a == "--explain") {
        for (layer, i, name, outcome) in &trace {
            println!("  {layer} rule {i}{}: {outcome}", name.as_ref().map(|n| format!(" ({n})")).unwrap_or_default());
        }
        if trace.is_empty() {
            println!("  (no rules)");
        }
    }
    match &decision.rule {
        Some((layer, 0, _)) => println!("decision: {}   [{layer}]", decision.action.describe()),
        Some((layer, i, name)) => println!("decision: {}   [{layer} rule {i}{}]", decision.action.describe(), name.as_ref().map(|n| format!(": {n}")).unwrap_or_default()),
        None => println!("decision: {}   [no rule matched]", decision.action.describe()),
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(yaml: &str) -> Router {
        let cfg: RoutingConfig = serde_yaml_ng::from_str(yaml).unwrap();
        let mut warnings = Vec::new();
        let rules = compile_all("profile", Path::new("test.yaml"), &cfg, &mut warnings);
        Router { profile: rules, external: cfg.external.as_deref().and_then(|e| Action::parse(e).ok()), sign_in: cfg.app_sign_in.as_deref().and_then(|e| Action::parse(e).ok()), warnings, ..Router::default() }
    }

    fn req(url: &str, source: Source, kind: Kind, target: Target) -> Request {
        Request { url: url.into(), source, kind, target }
    }

    fn ext(url: &str) -> Request {
        req(url, Source::External, Kind::External, Target::SameTab)
    }

    fn click(url: &str, ws: &str) -> Request {
        req(url, Source::Tab(Some(ws.into())), Kind::Link, Target::SameTab)
    }

    #[test]
    fn recognises_sign_ins_started_by_other_applications() {
        let yes = [
            "https://accounts.example.com/o/oauth2/v2/auth?client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A8080%2Fcallback&response_type=code",
            "https://login.example.com/authorize?response_type=code&redirect_uri=http://127.0.0.1:53124/cb&code_challenge=xyz",
            "https://auth.example.com/authorize?client_id=1&redirect_uri=http%3A%2F%2F%5B%3A%3A1%5D%3A9000%2Fcb",
            "https://claude.example.com/oauth/authorize?client_id=app&redirect_uri=claude%3A%2F%2Fauth%2Fcallback&response_type=code",
            "https://auth.example.com/authorize?client_id=app&redirect_uri=com.example.app%3A%2Foauth2redirect",
            "https://github.example/login/device?user_code=ABCD-1234",
        ];
        for u in yes {
            assert!(looks_like_app_sign_in(u), "{u}");
        }
        let no = [
            "https://example.com/",
            "https://example.com/login",
            // A redirect to a web site, or no marker: an ordinary page.
            "https://accounts.example.com/authorize?client_id=abc&redirect_uri=https%3A%2F%2Fapp.example.org%2Fcb&response_type=code",
            "https://example.com/go?redirect_uri=http://localhost:3000/",
            "https://example.com/device-list",
            "https://example.com/x?user_code=1",
            "mailto:a@b.c",
            "claude://auth?client_id=a&redirect_uri=http://localhost:1/",
            "not a url",
        ];
        for u in no {
            assert!(!looks_like_app_sign_in(u), "{u}");
        }
    }

    #[test]
    fn callback_schemes() {
        let u = |r: &str| format!("https://a.example/authorize?client_id=1&redirect_uri={r}");
        assert_eq!(sign_in_callback_scheme(&u("claude%3A%2F%2Fauth")), Some("claude".into()));
        assert_eq!(sign_in_callback_scheme(&u("com.example.app%3A%2Fcb")), Some("com.example.app".into()));
        assert_eq!(sign_in_callback_scheme(&u("http%3A%2F%2Flocalhost%3A1%2F")), None);
        assert_eq!(sign_in_callback_scheme("https://a.example/"), None);
    }

    #[test]
    fn query_decoding() {
        assert_eq!(query_decode("a%2Fb+c%3D"), "a/b c=");
        assert_eq!(query_decode("100%"), "100%");
        assert_eq!(query_decode("%zz"), "%zz");
        let p = query_pairs("https://x/?a=1&b=%26&c&=d#frag=2");
        assert_eq!(p, [("a".into(), "1".into()), ("b".into(), "&".into()), ("c".into(), "".into()), ("".into(), "d".into())]);
    }

    #[test]
    fn sign_ins_get_their_own_window_by_default_and_rules_can_override() {
        let url = "https://accounts.example.com/authorize?client_id=a&redirect_uri=http%3A%2F%2Flocalhost%3A1%2Fcb&response_type=code";
        let r = rules("rules: []\n");
        let d = r.route(&ext(url));
        assert_eq!(d.action, Action::Ephemeral);
        assert_eq!(d.rule.as_ref().map(|r| r.0.as_str()), Some("routing.app_sign_in"));
        // Only for links from other applications.
        assert_eq!(r.route(&click(url, "w")).action, Action::Allow);
        // The default can be changed or switched off.
        assert_eq!(rules("app_sign_in: workspace:auth\n").route(&ext(url)).action, Action::Workspace("auth".into()));
        assert_eq!(rules("app_sign_in: allow\n").route(&ext(url)).action, Action::Allow);
        // A rule beats the default, and can single sign-ins out.
        let r = rules("rules:\n  - match: { url: ['accounts.example.com'], app_sign_in: true }\n    open: profile:personal\n  - match: { url: ['accounts.example.com'], app_sign_in: false }\n    open: workspace:web\n");
        assert_eq!(r.route(&ext(url)).action, Action::Profile { profile: "personal".into(), workspace: None });
        assert_eq!(r.route(&ext("https://accounts.example.com/settings")).action, Action::Workspace("web".into()));
        // The external default does not hide it.
        assert_eq!(rules("external: workspace:inbox\n").route(&ext(url)).action, Action::Ephemeral);
        assert_eq!(rules("external: workspace:inbox\n").route(&ext("https://news.net/")).action, Action::Workspace("inbox".into()));
    }

    #[test]
    fn actions_parse() {
        assert_eq!(Action::parse("allow").unwrap(), Action::Allow);
        assert_eq!(Action::parse("current").unwrap(), Action::Allow);
        assert_eq!(Action::parse("workspace:mail").unwrap(), Action::Workspace("mail".into()));
        assert_eq!(Action::parse("profile:work").unwrap(), Action::Profile { profile: "work".into(), workspace: None });
        assert_eq!(Action::parse("profile:work/workspace:mail").unwrap(), Action::Profile { profile: "work".into(), workspace: Some("mail".into()) });
        for bad in ["", "workspace:", "workspace:Bad Id", "profile:", "profile:work/mail", "profile:work/workspace:", "launch", "workspace"] {
            assert!(Action::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn first_matching_rule_wins_and_default_is_allow() {
        let r = rules("rules:\n  - name: mail\n    match: { url: ['mail.example.com'] }\n    open: workspace:mail\n  - match: { url: ['*.example.com'] }\n    open: workspace:other\n");
        let d = r.route(&ext("https://mail.example.com/inbox"));
        assert_eq!(d.action, Action::Workspace("mail".into()));
        assert_eq!(d.rule, Some(("profile".into(), 1, Some("mail".into()))));
        assert_eq!(r.route(&ext("https://x.example.com/")).action, Action::Workspace("other".into()));
        assert_eq!(r.route(&ext("https://unrelated.net/")), Decision { action: Action::Allow, rule: None });
    }

    #[test]
    fn selectors_combine_with_and_and_alternatives_with_or() {
        let r = rules("rules:\n  - match: { url: ['a.com', 'b.com'], from: [external, 'workspace:chat'], target: [new_tab] }\n    open: block\n");
        let blocked = |x: Request| r.route(&x).action == Action::Block;
        assert!(blocked(req("https://a.com/", Source::External, Kind::External, Target::NewTab)));
        assert!(blocked(req("https://b.com/", Source::Tab(Some("chat".into())), Kind::Link, Target::NewTab)));
        assert!(!blocked(req("https://c.com/", Source::External, Kind::External, Target::NewTab)), "url");
        assert!(!blocked(req("https://a.com/", Source::External, Kind::External, Target::SameTab)), "target");
        assert!(!blocked(req("https://a.com/", Source::Tab(Some("docs".into())), Kind::Link, Target::NewTab)), "source");
        assert!(!blocked(req("https://a.com/", Source::Tab(None), Kind::Link, Target::NewTab)), "ephemeral is not a workspace");
    }

    #[test]
    fn kinds_default_to_links_and_external_and_typed_is_opt_in() {
        let r = rules("rules:\n  - match: { url: ['a.com'] }\n    open: block\n  - match: { url: ['t.com'], kind: [typed] }\n    open: block\n");
        let blocked = |x: Request| r.route(&x).action == Action::Block;
        assert!(blocked(ext("https://a.com/")));
        assert!(blocked(click("https://a.com/", "w")));
        assert!(!blocked(req("https://a.com/", Source::Tab(None), Kind::Typed, Target::SameTab)), "typing an address is not routed unless asked");
        assert!(blocked(req("https://t.com/", Source::Tab(None), Kind::Typed, Target::SameTab)));
        assert!(!blocked(click("https://t.com/", "w")));
    }

    #[test]
    fn rules_can_open_web_apps_within_their_scope() {
        assert_eq!(Action::parse("app:mail").unwrap(), Action::App("mail".into()));
        assert!(Action::parse("app:Bad Id").is_err());
        let mut r = rules("external: app:mail\nrules:\n  - name: mail\n    match: { url: ['mail.example.com', 'other.example'] }\n    open: app:mail\n  - name: from app\n    match: { from: ['app:mail'], url: ['x.com'] }\n    open: block\n");
        r.app_scopes.insert("mail".into(), vec!["mail.example.com".into()]);
        assert_eq!(r.route(&ext("https://mail.example.com/inbox")).action, Action::App("mail".into()));
        assert_eq!(r.route(&click("https://mail.example.com/inbox", "w")).action, Action::App("mail".into()));
        // An address outside the app's scope is not delivered to it: the rule is skipped.
        let (d, trace) = r.explain(&ext("https://other.example/"));
        assert_eq!(d.action, Action::Allow, "neither the rule nor `external` can deliver an address outside the scope");
        assert!(trace.iter().any(|t| t.3.contains("outside the scope of web app")), "{trace:?}");
        // A link clicked in the app itself is not sent to the app again.
        assert_eq!(r.route(&click("https://mail.example.com/inbox", "mail")).action, Action::Allow);
        // A rule can be about links from an app, and apps are named in the warnings about missing ones.
        assert_eq!(r.route(&click("https://x.com/", "mail")).action, Action::Block);
        assert_eq!(r.referenced_apps(), ["mail"]);
    }

    #[test]
    fn schemes_and_ephemeral_source() {
        let r = rules("rules:\n  - match: { scheme: [mailto, zoommtg] }\n    open: system\n  - match: { from: [ephemeral] }\n    open: workspace:scratch\n");
        assert_eq!(r.route(&ext("mailto:a@b.c")).action, Action::System);
        assert_eq!(r.route(&ext("ZOOMMTG://x")).action, Action::System);
        assert_eq!(r.route(&req("https://x.com/", Source::Tab(None), Kind::Link, Target::SameTab)).action, Action::Workspace("scratch".into()));
        assert_eq!(r.route(&click("https://x.com/", "w")).action, Action::Allow);
    }

    #[test]
    fn external_default_applies_only_to_external_links() {
        let r = rules("external: workspace:inbox\nrules:\n  - match: { url: ['a.com'] }\n    open: workspace:a\n");
        assert_eq!(r.route(&ext("https://z.com/")).action, Action::Workspace("inbox".into()));
        assert_eq!(r.route(&click("https://z.com/", "w")).action, Action::Allow);
        assert_eq!(r.route(&ext("https://a.com/")).action, Action::Workspace("a".into()), "a rule beats the default");
    }

    #[test]
    fn invalid_rules_are_skipped_with_a_warning() {
        let r = rules("rules:\n  - match: { url: ['a.com'] }\n    open: teleport\n  - match: { from: ['nowhere'] }\n    open: block\n  - match: { url: ['ok.com'] }\n    open: block\n");
        assert_eq!(r.warnings.len(), 2, "{:?}", r.warnings);
        assert!(r.warnings[0].contains("rule 1") && r.warnings[1].contains("rule 2"));
        assert_eq!(r.route(&ext("https://ok.com/")).action, Action::Block);
    }

    #[test]
    fn workspace_rules_come_first_for_their_own_tabs() {
        let mut r = rules("rules:\n  - match: { url: ['x.com'] }\n    open: workspace:profilewide\n");
        r.by_workspace.insert("chat".into(), vec![Rule::compile(&serde_yaml_ng::from_str("match: { url: ['x.com'] }\nopen: workspace:chatonly\n").unwrap()).unwrap()]);
        assert_eq!(r.route(&click("https://x.com/", "chat")).action, Action::Workspace("chatonly".into()));
        assert_eq!(r.route(&click("https://x.com/", "docs")).action, Action::Workspace("profilewide".into()));
        assert_eq!(r.route(&ext("https://x.com/")).action, Action::Workspace("profilewide".into()), "workspace rules only judge their own tabs' links");
        let (_, trace) = r.explain(&click("https://x.com/", "chat"));
        assert_eq!(trace[0].0, "workspace chat");
    }

    #[test]
    fn modal_rules_and_the_move_button() {
        let r = rules("rules:\n  - name: modal first\n    match: { url: ['chat.example.com'] }\n    open: modal\n  - name: then a workspace\n    match: { url: ['chat.example.com'] }\n    open: workspace:chat\n  - match: { url: ['only-modal.example'] }\n    open: modal\n");
        let url = "https://chat.example.com/room";
        assert_eq!(r.route(&click(url, "w")).action, Action::Modal);
        // What the modal's move button asks: the first rule that is not a modal one.
        assert_eq!(r.route_ignoring_modal(&click(url, "w")).action, Action::Workspace("chat".into()));
        // Nothing else matches: carry on (a tab where the modal was opened).
        assert_eq!(r.route_ignoring_modal(&click("https://only-modal.example/", "w")).action, Action::Allow);
        // A default of `modal` for external links is skipped too.
        let d = rules("external: modal\n");
        assert_eq!(d.route(&ext("https://x.net/")).action, Action::Modal);
        assert_eq!(d.route_ignoring_modal(&ext("https://x.net/")).action, Action::Allow);
        assert_eq!(Action::parse("modal").unwrap(), Action::Modal);
    }

    #[test]
    fn explain_lists_why_rules_did_not_match() {
        let r = rules("rules:\n  - name: a\n    match: { url: ['a.com'] }\n    open: block\n  - name: b\n    match: { url: ['b.com'], from: [external] }\n    open: block\n");
        let (d, trace) = r.explain(&click("https://b.com/", "w"));
        assert_eq!(d.action, Action::Allow);
        let outcomes: Vec<&str> = trace.iter().map(|t| t.3.as_str()).collect();
        assert_eq!(outcomes, ["no (url)", "no (source)"]);
    }

    #[test]
    fn known_redirectors_are_unwrapped() {
        let r = Router::default();
        let u = |s: &str| r.unwrap(s);
        let dest = "https://miro.com/app/board/uXj=/";
        let enc = "https%3A%2F%2Fmiro.com%2Fapp%2Fboard%2FuXj%3D%2F";
        assert_eq!(u(&format!("https://www.google.com/url?q={enc}&sa=D&usg=abc")), dest, "Docs, Gmail, Chat");
        assert_eq!(u(&format!("https://www.google.co.nz/url?sa=t&url={enc}&ved=1")), dest, "another Google site, the url parameter");
        assert_eq!(u(&format!("https://l.facebook.com/l.php?u={enc}&h=AT0")), dest);
        assert_eq!(u(&format!("https://eur01.safelinks.protection.outlook.com/?url={enc}&data=x")), dest);
        assert_eq!(u(&format!("https://nam12.safelinks.protection.outlook.com/ap/w-59584e83/?url={enc}&data=x")), dest, "an attachment's Safe Link");
        assert_eq!(u(&format!("https://usg01.safelinks.protection.office365.us/?url={enc}&data=x")), dest, "Government clouds");
        assert_eq!(u(&format!("https://statics.teams.cdn.office.net/evergreen-assets/safelinks/1/atp-safelinks.html?url={enc}&locale=en-us&dest=https%3A%2F%2Fteams.microsoft.com%2Fapi%2Fatp%2Fv1%2Furlclick")), dest, "Teams");
        assert_eq!(u(&format!("https://outlook.office.com/owa/redir.aspx?C=abc&URL={enc}&")), dest, "Outlook on the web, URL in capitals");
        assert_eq!(u(&format!("https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?url={enc}&locale=en-us")), dest, "Teams on its new CDN host");
        assert_eq!(u(&format!("https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html#url={enc}&locale=en-us")), dest, "the address in the fragment");
        assert_eq!(u(&format!("https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?target={enc}&dest=https%3A%2F%2Fteams.microsoft.com%2Fapi%2Fatp%2Fv1%2Furlclick")), dest, "another argument name, not Microsoft's click endpoint");
        assert_eq!(u(&format!("https://slack-redir.net/link?url={enc}")), dest);
        assert_eq!(u(&format!("https://www.linkedin.com/safety/go/?url={enc}")), dest);
        assert_eq!(u(&format!("https://duckduckgo.com/l/?uddg={enc}&rut=1")), dest);
        assert_eq!(u(&format!("https://www.youtube.com/redirect?q={enc}&event=video")), dest);
        // Two levels (a redirector inside a redirector).
        let inner = format!("https://www.google.com/url?q={enc}");
        let outer = format!("https://l.facebook.com/l.php?u={}", inner.replace(':', "%3A").replace('/', "%2F").replace('?', "%3F").replace('=', "%3D"));
        assert_eq!(u(&outer), dest, "nested");
    }

    #[test]
    fn the_teams_safe_links_page_is_an_interstitial_and_others_are_not() {
        assert!(is_interstitial("https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html"));
        assert!(is_interstitial("https://statics.teams.cdn.office.net/evergreen-assets/safelinks/1/atp-safelinks.html?url=x"));
        assert!(!is_interstitial("https://evil.example/evergreen-assets/safelinks/2/atp-safelinks.html"));
        assert!(!is_interstitial("https://nam02.safelinks.protection.outlook.com/?url=x"), "that one is an HTTP redirect");
        assert!(looks_like_safelink("https://x.safelinks.protection.outlook.com/?url=x") && looks_like_safelink("https://a.example/safelinks/2/atp-safelinks.html"));
        assert!(!looks_like_safelink("https://example.com/"));
    }

    #[test]
    fn only_real_redirectors_with_a_web_destination_are_unwrapped() {
        let r = Router::default();
        for same in [
            "https://miro.com/app/board/x/",
            "https://www.google.com/search?q=https%3A%2F%2Fmiro.com", // a search, not /url
            "https://www.google.com/url?sa=D",                       // no destination
            "https://www.google.com/url?q=javascript%3Aalert(1)",    // not a web address
            "https://google.evil.example/url?q=https%3A%2F%2Fmiro.com", // not a Google site
            "https://notgoogle.com/url?q=https%3A%2F%2Fmiro.com",
            "https://l.facebook.com/other?u=https%3A%2F%2Fmiro.com",
            "https://statics.teams.cdn.office.net/evergreen-assets/other.html?url=https%3A%2F%2Fmiro.com", // not the Safe Links page
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html", // nothing to read
            "https://evil.example/evergreen-assets/safelinks/2/atp-safelinks.html?url=https%3A%2F%2Fmiro.com", // not Microsoft's host
            "https://outlook.office.com/mail/inbox?url=https%3A%2F%2Fmiro.com",
            "https://notsafelinks.protection.outlook.com.evil.example/?url=https%3A%2F%2Fmiro.com",
        ] {
            assert_eq!(r.unwrap(same), same, "{same}");
        }
        // The known list can be switched off.
        let off = Router { no_known_unwrap: true, ..Router::default() };
        let g = "https://www.google.com/url?q=https%3A%2F%2Fmiro.com%2F";
        assert_eq!(off.unwrap(g), g);
    }

    #[test]
    fn redirectors_can_be_added_in_the_configuration() {
        let dir = std::env::temp_dir().join(format!("browsah-unwrap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.yaml");
        std::fs::write(&file, "routing:\n  follow_redirects: true\n  unwrap:\n    - url: ['go.example.com/out', '**.tracker.example']\n      param: [to, dest]\n    - url: ['x.example']\n      param: u\n").unwrap();
        let r = Router::load(&file, None);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert!(r.follow_redirects);
        assert_eq!(r.unwrap("https://go.example.com/out?to=https%3A%2F%2Fmiro.com%2F"), "https://miro.com/");
        assert_eq!(r.unwrap("https://a.tracker.example/c?dest=https%3A%2F%2Fmiro.com%2F"), "https://miro.com/");
        assert_eq!(r.unwrap("https://x.example/?u=https%3A%2F%2Fmiro.com%2F"), "https://miro.com/", "a single parameter name");
        assert_eq!(r.unwrap("https://go.example.com/other?to=https%3A%2F%2Fmiro.com%2F"), "https://go.example.com/other?to=https%3A%2F%2Fmiro.com%2F", "a different path");
        // Known redirectors still work alongside.
        assert_eq!(r.unwrap("https://www.google.com/url?q=https%3A%2F%2Fmiro.com%2F"), "https://miro.com/");
        std::fs::write(&file, "routing:\n  unwrap_known: false\n").unwrap();
        let r = Router::load(&file, None);
        assert!(!r.follow_redirects);
        assert_eq!(r.unwrap("https://www.google.com/url?q=https%3A%2F%2Fmiro.com%2F"), "https://www.google.com/url?q=https%3A%2F%2Fmiro.com%2F");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_schemes_the_browser_does_not_handle_go_to_the_desktop() {
        for (url, scheme) in [("mailto:a@b.c", "mailto"), ("CLAUDE://x", "claude"), ("zoommtg://join", "zoommtg"), ("com.example.app:/cb", "com.example.app"), ("ftp://a.example/", "ftp")] {
            assert_eq!(desktop_scheme(url).as_deref(), Some(scheme), "{url}");
        }
        for url in ["http://a.example/", "HTTPS://a.example/", "file:///tmp/a", "about:blank", "data:text/plain,a", "javascript:void(0)", "chrome-extension://abc/popup.html", "devtools://devtools/x", "a.example", "", ":x", "a b:c"] {
            assert_eq!(desktop_scheme(url), None, "{url}");
        }
    }

    #[test]
    fn scheme_handlers_make_web_addresses_and_the_profile_wins() {
        let mut handlers = BTreeMap::new();
        let mut warnings = Vec::new();
        let layer = |yaml: &str| serde_yaml_ng::from_str::<RoutingConfig>(yaml).unwrap();
        add_handlers(&mut handlers, &layer("scheme_handlers: { mailto: 'https://a.example/?u=%s', tel: 'https://t.example/%s', https: 'https://x/%s', bad: 'https://x/', worse: 'ftp://x/%s' }"), &mut warnings);
        add_handlers(&mut handlers, &layer("scheme_handlers: { 'MAILTO:': 'https://mail.google.com/mail/?extsrc=mailto&url=%s' }"), &mut warnings);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        let r = Router { scheme_handlers: handlers, ..Router::default() };
        assert_eq!(r.handler_url("mailto:a@b.c?subject=A%26B c").as_deref(), Some("https://mail.google.com/mail/?extsrc=mailto&url=mailto%3Aa%40b.c%3Fsubject%3DA%2526B%20c"));
        assert_eq!(r.handler_url("TEL:1").as_deref(), Some("https://t.example/TEL%3A1"));
        assert_eq!(r.handler_url("zoommtg://x"), None);
        assert_eq!(r.handler_url("https://a.example/"), None);
    }

    #[test]
    fn a_gmail_compose_address_is_delivered_to_the_app() {
        let mut r = rules("rules:\n  - match: { url: ['mail.google.com'] }\n    open: app:gmail\n");
        let web = "https://mail.google.com/mail/?extsrc=mailto&url=mailto%3Aa%40b.c";
        for scope in ["mail.google.com", "mail.google.com/mail/*"] {
            r.app_scopes.insert("gmail".into(), vec![scope.into()]);
            assert_eq!(r.route(&req(web, Source::External, Kind::External, Target::SameTab)).action, Action::App("gmail".into()), "{scope}");
        }
    }

    #[test]
    fn docs_cover_every_routing_option() {
        let docs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/config/routing.md")).expect("docs/config/routing.md exists");
        fn fields<T: serde::de::DeserializeOwned>() -> Vec<String> {
            let err = serde_yaml_ng::from_str::<T>("{ __nope__: 1 }").err().unwrap().to_string();
            err.split("expected").nth(1).unwrap_or("").split('`').skip(1).step_by(2).map(str::to_owned).collect()
        }
        let mut paths: Vec<String> = fields::<RoutingConfig>().into_iter().map(|f| format!("routing.{f}")).collect();
        paths.extend(fields::<RuleConfig>().into_iter().map(|f| format!("routing.rules[].{f}")));
        paths.extend(fields::<MatchConfig>().into_iter().map(|f| format!("routing.rules[].match.{f}")));
        paths.extend(fields::<UnwrapConfig>().into_iter().map(|f| format!("routing.unwrap[].{f}")));
        assert!(paths.len() >= 9, "{paths:?}");
        for p in paths {
            assert!(docs.contains(&format!("| `{p}`")), "routing option {p} is not documented in docs/config/routing.md");
        }
    }

    #[test]
    fn example_routing_loads_without_warnings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut warnings = Vec::new();
        for f in ["examples/config.yaml", "examples/profile.yaml", "examples/workspace.yaml"] {
            let cfg = read_routing(&root.join(f), &mut warnings);
            let compiled = compile_all("example", &root.join(f), &cfg, &mut warnings);
            assert_eq!(compiled.len(), cfg.rules.len(), "{f}");
        }
        assert!(warnings.is_empty(), "{warnings:?}");
        let profile_rules = read_routing(&root.join("examples/profile.yaml"), &mut warnings);
        assert!(!profile_rules.rules.is_empty(), "examples/profile.yaml should show routing rules");
    }
}
