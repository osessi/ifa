//! Live notices from the notification banners (`banners.watch`, `notice.banner`).
//!
//! The brain sends the sources the owner watches (Gmail, WhatsApp: switched on and not
//! refused); the core observes the banners only while that list is not empty, and only when
//! Accessibility is already granted (no prompt). While the list is not empty, a check once a
//! minute ([`REARM_EVERY`]) re-arms the watch when it could not start (Accessibility granted
//! later) or ended (Notification Center restarted). Each banner goes to the brain only when it
//! matches a watched source ([`match_banner`]), comes from an app that is not denied, does not
//! look like a one-time code once cleaned exactly as sent, was not already sent in the last
//! minute, and at most [`MAX_PER_MINUTE`] times a minute per source. Banner text never reaches
//! the logs.
//!
//! Incoming calls (step 12, Task D3): while `calls.announce` is on the watch also runs with an
//! empty list; a banner with an accept and a decline control ([`classify_call`]) from an app
//! that is not denied goes to the call sink (`crate::calls`) instead of the notices.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ifa_screen::{
    banner_has_code, classify_call, fold_text, match_banner, AppAccess, AppInfo, Banner,
    BannerRead, BannerToken, BannerWatchRule, CallBanner, PrivacyRules, ScreenError,
    UnsupportedBannerWatch, WatchGuard, ALWAYS_PRIVATE_BROWSER_BUNDLES, KNOWN_BROWSER_BUNDLES,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::brain::InboundError;
use crate::core_api::{invalid_params, parse};
use crate::protected::display_text;
pub use crate::screen_api::BrainNotifier;
pub use ifa_screen::BannerWatch;

/// Most banners of one source sent to the brain in any minute.
pub const MAX_PER_MINUTE: usize = 20;
/// How often the watch is re-armed while the list is not empty.
pub const REARM_EVERY: Duration = Duration::from_secs(60);
/// An identical banner of the same source within this window is sent once.
const DEDUPE_WINDOW: Duration = Duration::from_secs(60);
const MAX_RULES: usize = 4;
const MAX_NAMES: usize = 4;
const MAX_HOSTS: usize = 4;
const TITLE_MAX_CHARS: usize = 200;
const BODY_MAX_CHARS: usize = 500;

/// Apps whose banners may be calls: macOS bundle ids and Windows executables (lowercase). Never a
/// browser: a web page could draw a call-looking notification. Ids read from the vendors' bundles;
/// the owner session confirms which of them post answerable banners (S4 table).
const CALL_APPS: [&str; 18] = [
    "com.apple.facetime",
    "com.apple.mobilephone",
    "net.whatsapp.whatsapp",
    "desktop.whatsapp",
    "com.microsoft.teams",
    "com.microsoft.teams2",
    "us.zoom.xos",
    "com.skype.skype",
    "org.whispersystems.signal-desktop",
    "ru.keepcoder.telegram",
    "com.tdesktop.telegram",
    "com.facebook.archon",
    "com.facebook.archon.developerid",
    "com.tinyspeck.slackmacgap",
    "com.hnc.discord",
    "com.viber.osx",
    "com.cisco.webexmeetingsapp",
    "com.ringcentral.glip",
];
const CALL_EXES: [&str; 12] = [
    "whatsapp.exe",
    "ms-teams.exe",
    "teams.exe",
    "zoom.exe",
    "skype.exe",
    "signal.exe",
    "telegram.exe",
    "messenger.exe",
    "slack.exe",
    "discord.exe",
    "viber.exe",
    "phoneexperiencehost.exe",
];

/// `id` (a bundle id, or an executable path on Windows) is a known calling app.
pub fn is_call_app(id: &str) -> bool {
    let id = id.to_lowercase();
    let exe = id.rsplit(['/', '\\']).next().unwrap_or_default();
    CALL_APPS.contains(&id.as_str()) || CALL_EXES.contains(&exe)
}

/// Receives each incoming call banner and its app's bundle id, on the observer's thread.
pub type CallSink = Box<dyn Fn(CallBanner, String) + Send + Sync>;

/// Bundle id of an installed app from its name (`None`: unknown).
pub type AppResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Resolver backed by the system's installed apps.
pub fn resolver(system: &Arc<dyn ifa_platform::SystemControl>) -> AppResolver {
    let system = system.clone();
    Arc::new(move |name: &str| system.resolve_app(name).ok().map(|a| a.bundle_id))
}

/// At most `max` events in any `window`.
#[derive(Debug)]
pub(crate) struct RateCap {
    max: usize,
    window: Duration,
    times: VecDeque<Instant>,
}

impl RateCap {
    pub(crate) fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            times: VecDeque::new(),
        }
    }

    /// True (and counted) when one more event fits at `now`.
    pub(crate) fn admit(&mut self, now: Instant) -> bool {
        while self
            .times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.window)
        {
            self.times.pop_front();
        }
        if self.times.len() >= self.max {
            return false;
        }
        self.times.push_back(now);
        true
    }
}

struct Inner {
    rules: RwLock<Vec<BannerWatchRule>>,
    /// The core's denied apps (`None`: not loaded, every banner dropped).
    denied: RwLock<Option<Vec<String>>>,
    resolve: AppResolver,
    /// App name → bundle id, resolved once per name.
    bundles: Mutex<HashMap<String, Option<String>>>,
    /// Per-source rate caps.
    rate: Mutex<HashMap<String, RateCap>>,
    /// Hashes of the banners sent in the last [`DEDUPE_WINDOW`].
    recent: Mutex<VecDeque<(Instant, u64)>>,
    notifier: OnceLock<BrainNotifier>,
    /// `calls.announce`: call banners are watched for and sent to `call_sink`.
    calls: AtomicBool,
    call_sink: OnceLock<CallSink>,
}

/// `t` cleaned as sent: [`fold_text`], no control or format character, at most `max` UTF-16
/// units (the protocol's count), elided in the middle.
fn clean_text(t: &str, max: usize) -> Option<String> {
    let folded = fold_text(t);
    let mut chars = max;
    let out = loop {
        let out = display_text(&folded, chars);
        let units = out.encode_utf16().count();
        if units <= max || chars <= 1 {
            break out;
        }
        chars -= (units - max).div_ceil(2).max(1);
    };
    Some(out).filter(|t| !t.trim().is_empty())
}

impl Inner {
    /// Kind and bundle id of the banner's app: `None` when denied, unknown, a private-only
    /// browser or Ifa itself (fail closed); else whether it is a known browser.
    fn app_kind(&self, name: &str) -> Option<(AppKind, String)> {
        let denied = self
            .denied
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let bundle = self
            .bundles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(name.to_string())
            .or_insert_with(|| (self.resolve)(name))
            .clone()?
            .to_lowercase();
        let mut rules = PrivacyRules::new(std::process::id() as i32);
        rules.denied_bundles = denied;
        let app = AppInfo {
            pid: 0,
            bundle_id: Some(bundle.clone()),
            name: name.to_string(),
        };
        if rules.app_access(&app) == AppAccess::Denied
            || bundle == IFA_BUNDLE
            || ALWAYS_PRIVATE_BROWSER_BUNDLES.contains(&bundle.as_str())
        {
            return None;
        }
        let kind = if KNOWN_BROWSER_BUNDLES.contains(&bundle.as_str()) {
            AppKind::Browser
        } else {
            AppKind::App
        };
        Some((kind, bundle))
    }

    /// A banner read: an incoming call goes to the call sink (while calls are on), anything
    /// else to the notices.
    fn on_read(&self, r: BannerRead) {
        if self.calls.load(Ordering::SeqCst) {
            if let Some(call) = classify_call(&r) {
                match (self.app_kind(&call.app), self.call_sink.get()) {
                    (Some((AppKind::App, bundle)), Some(sink)) if is_call_app(&bundle) => {
                        sink(call, bundle)
                    }
                    _ => log::debug!("call banner of a denied, unknown or non-calling app dropped"),
                }
                return;
            }
        }
        self.on_banner(r.banner);
    }

    fn on_banner(&self, b: Banner) {
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner()).clone();
        if rules.is_empty() {
            return;
        }
        // Cheap check first: a banner that can match no rule is never resolved.
        if match_banner(&b, &rules, &[], false).is_none()
            && match_banner(&b, &rules, &[], true).is_none()
        {
            return;
        }
        let Some((kind, _)) = self.app_kind(&b.app_name) else {
            log::debug!("banner of a denied or unknown app dropped");
            return;
        };
        let Some(source) = match_banner(&b, &rules, &[], kind == AppKind::Browser) else {
            return;
        };
        // The check runs on the text exactly as sent, and on the whole cleaned text.
        let clean = |t: &Option<String>, max: usize| t.as_deref().and_then(|t| clean_text(t, max));
        let sent = Banner {
            app_name: b.app_name.clone(),
            title: clean(&b.title, TITLE_MAX_CHARS),
            subtitle: clean(&b.subtitle, TITLE_MAX_CHARS),
            body: clean(&b.body, BODY_MAX_CHARS),
        };
        let whole = Banner {
            title: clean(&b.title, usize::MAX),
            subtitle: clean(&b.subtitle, usize::MAX),
            body: clean(&b.body, usize::MAX),
            ..sent.clone()
        };
        if banner_has_code(&sent) || banner_has_code(&whole) {
            log::debug!("banner dropped: looks like a one-time code ({source})");
            return;
        }
        let now = Instant::now();
        let mut h = DefaultHasher::new();
        (&source, &sent.title, &sent.subtitle, &sent.body).hash(&mut h);
        let digest = h.finish();
        {
            let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            while recent
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) >= DEDUPE_WINDOW)
            {
                recent.pop_front();
            }
            if recent.iter().any(|(_, d)| *d == digest) {
                log::debug!("banner dropped: already sent ({source})");
                return;
            }
            let admitted = self
                .rate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(source.clone())
                .or_insert_with(|| RateCap::new(MAX_PER_MINUTE, Duration::from_secs(60)))
                .admit(now);
            if !admitted {
                log::debug!("banner dropped: more than {MAX_PER_MINUTE} a minute ({source})");
                return;
            }
            recent.push_back((now, digest));
        }
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let params = json!({
            "source": source,
            "at": at,
            "title": sent.title,
            "subtitle": sent.subtitle,
            "body": sent.body,
        });
        match self.notifier.get() {
            Some(notify) => notify("notice.banner", params),
            None => log::debug!("banner with no brain notifier"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppKind {
    App,
    Browser,
}

/// Ifa's own bundle id: its banners never reach the brain.
const IFA_BUNDLE: &str = "app.ifa.desktop";

/// The running watch and what re-arms it.
struct Armed {
    watch: Arc<dyn BannerWatch>,
    inner: Arc<Inner>,
    guard: Mutex<Option<WatchGuard>>,
    /// Number of the last start; an `ended` of an older start is ignored.
    generation: Arc<AtomicU64>,
    /// The last started watch ended on its own.
    ended: Arc<AtomicBool>,
}

impl Armed {
    /// The watch is wanted: a watched source, or calls on.
    fn wanted(&self) -> bool {
        self.inner.calls.load(Ordering::SeqCst)
            || !self
                .inner
                .rules
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
    }

    /// Starts the watch when it is wanted and not running (never started, refused, or ended);
    /// true when it runs.
    fn ensure(&self) -> bool {
        let mut guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
        if self.ended.swap(false, Ordering::SeqCst) {
            *guard = None;
        }
        if !self.wanted() {
            *guard = None;
            return false;
        }
        if guard.is_none() {
            let inner = Arc::clone(&self.inner);
            let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            let (current, ended) = (Arc::clone(&self.generation), Arc::clone(&self.ended));
            let on_end = move || {
                if current.load(Ordering::SeqCst) == generation {
                    ended.store(true, Ordering::SeqCst);
                }
            };
            match self
                .watch
                .start_reads(Box::new(move |r| inner.on_read(r)), Box::new(on_end))
            {
                Ok(g) => *guard = Some(g),
                Err(e) => log::info!("banner watch not started: {e}"),
            }
        }
        guard.is_some() && !self.ended.load(Ordering::SeqCst)
    }
}

/// The banner watch held by the core.
pub struct Banners {
    armed: Arc<Armed>,
    /// Stops the re-arm check when dropped (`None`: not running).
    rearm: Mutex<Option<mpsc::Sender<()>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleParam {
    source: String,
    names: Vec<String>,
    hosts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchParams {
    rules: Vec<RuleParam>,
}

fn valid_rule(r: &RuleParam) -> bool {
    let source_ok = (1..=32).contains(&r.source.len())
        && r.source
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c == b'_');
    let host_ok = |h: &String| {
        (1..=253).contains(&h.len())
            && h.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
    };
    let name_ok = |n: &String| (1..=40).contains(&n.chars().count()) && !n.trim().is_empty();
    source_ok
        && r.names.len() <= MAX_NAMES
        && r.names.iter().all(name_ok)
        && r.hosts.len() <= MAX_HOSTS
        && r.hosts.iter().all(host_ok)
}

impl Banners {
    pub fn new(watch: Arc<dyn BannerWatch>, resolve: AppResolver) -> Self {
        Self {
            armed: Arc::new(Armed {
                watch,
                inner: Arc::new(Inner {
                    rules: RwLock::default(),
                    denied: RwLock::default(),
                    resolve,
                    bundles: Mutex::default(),
                    rate: Mutex::default(),
                    recent: Mutex::default(),
                    notifier: OnceLock::new(),
                    calls: AtomicBool::new(false),
                    call_sink: OnceLock::new(),
                }),
                guard: Mutex::default(),
                generation: Arc::default(),
                ended: Arc::default(),
            }),
            rearm: Mutex::default(),
        }
    }

    /// No banner watch on this system (`active: false`).
    pub fn unsupported(system: &Arc<dyn ifa_platform::SystemControl>) -> Self {
        Self::new(Arc::new(UnsupportedBannerWatch), resolver(system))
    }

    /// Notices go to the brain through `notifier`.
    pub fn with_notifier(self, notifier: BrainNotifier) -> Self {
        if self.armed.inner.notifier.set(notifier).is_err() {
            log::warn!("brain notifier already set for the banners");
        }
        self
    }

    /// The core's denied apps changed (`None`: not loaded).
    pub fn denied_changed(&self, denied: Option<Vec<String>>) {
        *self
            .armed
            .inner
            .denied
            .write()
            .unwrap_or_else(|e| e.into_inner()) = denied;
    }

    /// `banners.watch`: the watch runs while `rules` is not empty and Accessibility is granted.
    pub fn watch(&self, params: Value, denied: Option<Vec<String>>) -> Result<Value, InboundError> {
        let WatchParams { rules } = parse(params)?;
        if rules.len() > MAX_RULES || !rules.iter().all(valid_rule) {
            return Err(invalid_params());
        }
        self.denied_changed(denied);
        let rules: Vec<BannerWatchRule> = rules
            .into_iter()
            .map(|r| BannerWatchRule {
                source: r.source,
                names: r.names,
                hosts: r.hosts,
            })
            .collect();
        *self
            .armed
            .inner
            .rules
            .write()
            .unwrap_or_else(|e| e.into_inner()) = rules;
        let active = self.armed.ensure();
        self.keep_rearm();
        Ok(json!({ "ok": true, "active": active }))
    }

    /// Where incoming call banners go (set once, at startup).
    pub fn set_call_sink(&self, sink: CallSink) {
        if self.armed.inner.call_sink.set(sink).is_err() {
            log::warn!("call sink already set for the banners");
        }
    }

    /// `calls.announce` changed: the watch also runs for calls while it is on. True when the
    /// watch runs.
    pub fn set_calls(&self, on: bool, denied: Option<Vec<String>>) -> bool {
        self.denied_changed(denied);
        self.armed.inner.calls.store(on, Ordering::SeqCst);
        let active = self.armed.ensure();
        self.keep_rearm();
        active
    }

    /// Presses a call banner's control (blocking: an accessibility request).
    pub fn press(&self, token: BannerToken, control: usize) -> Result<(), ScreenError> {
        self.armed.watch.press(token, control)
    }

    /// The minute re-arm check runs while the watch is wanted, and only then.
    fn keep_rearm(&self) {
        let mut rearm = self.rearm.lock().unwrap_or_else(|e| e.into_inner());
        if !self.armed.wanted() {
            *rearm = None;
        } else if rearm.is_none() {
            let (tx, rx) = mpsc::channel::<()>();
            let armed = Arc::clone(&self.armed);
            let spawned = std::thread::Builder::new()
                .name("ifa-notifications-rearm".into())
                .spawn(move || {
                    // Ends when the sender drops (empty list, or the core goes away).
                    while let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(REARM_EVERY) {
                        armed.ensure();
                    }
                });
            match spawned {
                Ok(_) => *rearm = Some(tx),
                Err(e) => log::warn!("banner re-arm check not started: {e}"),
            }
        }
    }

    /// One re-arm check, as the minute check runs it.
    #[cfg(test)]
    fn rearm(&self) {
        self.armed.ensure();
    }

    /// The minute re-arm check runs.
    #[cfg(test)]
    fn rearm_running(&self) -> bool {
        self.rearm.lock().unwrap().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_screen::fakes::FakeBannerWatch;

    type Sent = Arc<Mutex<Vec<(&'static str, Value)>>>;

    fn banners(watch: Arc<FakeBannerWatch>) -> (Banners, Sent) {
        let resolve: AppResolver = Arc::new(|name: &str| match name {
            "WhatsApp" => Some("net.whatsapp.WhatsApp".into()),
            "Google Chrome" => Some("com.google.chrome".into()),
            "Ifa" => Some(IFA_BUNDLE.into()),
            "Notes" => Some("com.apple.Notes".into()),
            "FaceTime" => Some("com.apple.FaceTime".into()),
            "Tor Browser" => Some("org.torproject.torbrowser".into()),
            _ => None,
        });
        let sent: Sent = Arc::default();
        let s = sent.clone();
        let b = Banners::new(watch, resolve)
            .with_notifier(Box::new(move |m, p| s.lock().unwrap().push((m, p))));
        (b, sent)
    }

    fn rules() -> Value {
        json!({ "rules": [
            { "source": "gmail", "names": ["Gmail"], "hosts": ["mail.google.com"] },
            { "source": "whatsapp", "names": ["WhatsApp"], "hosts": ["web.whatsapp.com"] },
        ] })
    }

    fn wa(body: &str) -> Banner {
        Banner {
            app_name: "WhatsApp".into(),
            title: Some("Awa".into()),
            subtitle: None,
            body: Some(body.into()),
        }
    }

    #[test]
    fn watch_not_started_without_accessibility() {
        let w = Arc::new(FakeBannerWatch::untrusted());
        let (b, _) = banners(w.clone());
        assert_eq!(
            b.watch(rules(), Some(vec![])).unwrap(),
            json!({ "ok": true, "active": false })
        );
        assert!(!w.is_watching());
    }

    #[test]
    fn empty_rules_stop_watch() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        assert_eq!(b.watch(rules(), Some(vec![])).unwrap()["active"], true);
        assert!(w.is_watching());
        // Sent again: the running watch is kept.
        assert_eq!(b.watch(rules(), Some(vec![])).unwrap()["active"], true);
        assert_eq!(w.starts(), 1);
        assert_eq!(
            b.watch(json!({ "rules": [] }), Some(vec![])).unwrap(),
            json!({ "ok": true, "active": false })
        );
        assert!(!w.is_watching());
        w.show(wa("Salut"));
        assert!(sent.lock().unwrap().is_empty());
    }

    #[test]
    fn matched_banner_forwarded_clean() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        b.watch(rules(), Some(vec![])).unwrap();
        w.show(wa("J'arrive\u{202E} à 15 h"));
        w.show(Banner {
            app_name: "Google Chrome".into(),
            title: Some("Koffi".into()),
            subtitle: Some("mail.google.com".into()),
            body: Some("x".repeat(900)),
        });
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let (method, p) = &sent[0];
        assert_eq!(*method, "notice.banner");
        assert_eq!(p["source"], "whatsapp");
        assert_eq!(p["title"], "Awa");
        assert_eq!(p["subtitle"], Value::Null);
        assert_eq!(p["body"], "J'arrive à 15 h");
        assert!(p["at"].as_u64().unwrap() > 0);
        assert_eq!(sent[1].1["source"], "gmail");
        assert_eq!(
            sent[1].1["body"].as_str().unwrap().chars().count(),
            BODY_MAX_CHARS
        );
    }

    #[test]
    fn code_denied_unknown_and_ifa_banners_dropped() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        b.watch(rules(), Some(vec!["com.google.chrome".into()]))
            .unwrap();
        w.show(wa("Votre code : 482913"));
        // Hidden behind invisible or non-ASCII characters, cleaned before the check.
        w.show(wa("co\u{200B}de : 482\u{200B}913"));
        w.show(wa("Votre code WhatsApp : 123-456"));
        w.show(wa("ｃｏｄｅ ４８２９１３"));
        w.show(wa("Votre code : ٤٨٢٩١٣"));
        w.show(Banner {
            app_name: "Google Chrome".into(),
            title: Some("Koffi".into()),
            subtitle: Some("mail.google.com".into()),
            body: Some("Bonjour".into()),
        });
        w.show(Banner {
            app_name: "Gmail".into(), // unknown app: not resolvable, fail closed
            ..wa("Bonjour")
        });
        assert!(sent.lock().unwrap().is_empty());
        // Denied list not loaded: everything dropped.
        b.denied_changed(None);
        w.show(wa("Salut"));
        assert!(sent.lock().unwrap().is_empty());
        b.denied_changed(Some(vec![]));
        w.show(wa("Salut"));
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn host_match_only_from_browser_origin() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        b.watch(rules(), Some(vec![])).unwrap();
        let shown = |app: &str, subtitle: Option<&str>, body: &str| Banner {
            app_name: app.into(),
            title: Some("Awa".into()),
            subtitle: subtitle.map(Into::into),
            body: Some(body.into()),
        };
        // WhatsApp Web with a plain message: WhatsApp (local).
        w.show(shown(
            "Google Chrome",
            Some("web.whatsapp.com"),
            "on se voit demain",
        ));
        // Dropped: any host-like text outside the origin line (even « regarde
        // mail.google.com »), forged origin from a non-browser, host in the body
        // only, no origin, private-only browser.
        w.show(shown(
            "Google Chrome",
            Some("web.whatsapp.com"),
            "regarde mail.google.com",
        ));
        w.show(shown(
            "Google Chrome",
            Some("web.whatsapp.com"),
            "mail.google.com\nlien",
        ));
        w.show(shown("Notes", Some("mail.google.com"), "x"));
        w.show(shown("Google Chrome", None, "mail.google.com\nx"));
        w.show(shown("Google Chrome", Some("Nouveau message"), "x"));
        w.show(shown("Tor Browser", Some("mail.google.com"), "x"));
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1["source"], "whatsapp");
    }

    #[test]
    fn rate_capped_20_per_minute() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        b.watch(rules(), Some(vec![])).unwrap();
        for i in 0..25 {
            w.show(wa(&format!("message {i}")));
        }
        assert_eq!(sent.lock().unwrap().len(), MAX_PER_MINUTE);

        let mut cap = RateCap::new(MAX_PER_MINUTE, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!((0..20).all(|_| cap.admit(t0)));
        assert!(!cap.admit(t0 + Duration::from_secs(59)));
        assert!(cap.admit(t0 + Duration::from_secs(60)));
    }

    #[test]
    fn rate_capped_per_source_and_duplicates_dropped() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        b.watch(rules(), Some(vec![])).unwrap();
        // The same banner delivered twice is forwarded once.
        w.show(wa("Salut"));
        w.show(wa("Salut"));
        assert_eq!(sent.lock().unwrap().len(), 1);
        // A busy WhatsApp group does not starve Gmail.
        for i in 0..25 {
            w.show(wa(&format!("message {i}")));
        }
        w.show(Banner {
            app_name: "Google Chrome".into(),
            title: Some("Koffi".into()),
            subtitle: Some("mail.google.com".into()),
            body: Some("Bonjour".into()),
        });
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), MAX_PER_MINUTE + 1);
        assert_eq!(sent.last().unwrap().1["source"], "gmail");
    }

    #[test]
    fn capped_in_utf16_units_like_the_protocol() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        b.watch(rules(), Some(vec![])).unwrap();
        w.show(Banner {
            title: Some("😀".repeat(150)),
            ..wa(&"😀".repeat(400))
        });
        let sent = sent.lock().unwrap();
        let units = |k: &str| sent[0].1[k].as_str().unwrap().encode_utf16().count();
        assert!(units("title") <= TITLE_MAX_CHARS);
        assert!(units("body") <= BODY_MAX_CHARS);
        assert!(units("body") >= BODY_MAX_CHARS - 2);
    }

    #[test]
    fn watch_rearms_once_accessibility_is_granted() {
        let w = Arc::new(FakeBannerWatch::untrusted());
        let (b, sent) = banners(w.clone());
        assert_eq!(b.watch(rules(), Some(vec![])).unwrap()["active"], false);
        assert!(b.rearm_running());
        b.rearm();
        assert!(!w.is_watching());
        w.set_trusted(true);
        b.rearm();
        assert!(w.is_watching());
        w.show(wa("Salut"));
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert_eq!(b.watch(rules(), Some(vec![])).unwrap()["active"], true);
        assert_eq!(w.starts(), 1);
        b.watch(json!({ "rules": [] }), Some(vec![])).unwrap();
        assert!(!b.rearm_running());
        // Never re-armed with no rules.
        b.rearm();
        assert!(!w.is_watching());
    }

    #[test]
    fn watch_rearms_after_notification_center_restarts() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, _) = banners(w.clone());
        b.watch(rules(), Some(vec![])).unwrap();
        w.die();
        // Not trusted any more: the restart fails and `active` says so.
        w.set_trusted(false);
        assert_eq!(b.watch(rules(), Some(vec![])).unwrap()["active"], false);
        w.set_trusted(true);
        b.rearm();
        assert!(w.is_watching());
        assert_eq!(w.starts(), 2);
        // A healthy watch is left alone.
        b.rearm();
        assert_eq!(w.starts(), 2);
    }

    fn call_read(app: &str) -> BannerRead {
        let control = |l: &str| ifa_screen::BannerControl {
            label: l.into(),
            kind: ifa_screen::ControlKind::Button,
        };
        BannerRead {
            banner: Banner {
                app_name: app.into(),
                title: Some("Awa".into()),
                subtitle: None,
                body: Some("Appel vocal entrant".into()),
            },
            controls: vec![control("Accepter"), control("Refuser")],
            token: Some(BannerToken(3)),
        }
    }

    type Calls = Arc<Mutex<Vec<(Option<String>, String)>>>;

    fn with_calls(b: &Banners) -> Calls {
        let calls: Calls = Arc::default();
        let c = calls.clone();
        b.set_call_sink(Box::new(move |call, bundle| {
            c.lock().unwrap().push((call.caller, bundle))
        }));
        calls
    }

    #[test]
    fn call_banners_routed_even_with_no_watched_source() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        let calls = with_calls(&b);
        assert!(!w.is_watching());
        assert!(b.set_calls(true, Some(vec![])));
        assert!(w.is_watching());
        assert!(b.rearm_running());
        w.show_read(call_read("WhatsApp"));
        // A plain banner of an unwatched source still goes nowhere.
        w.show(wa("Salut"));
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(Some("Awa".to_string()), "net.whatsapp.whatsapp".to_string())]
        );
        assert!(sent.lock().unwrap().is_empty());
        // With WhatsApp watched, a call banner is a call, not a notice.
        b.watch(rules(), Some(vec![])).unwrap();
        w.show_read(call_read("WhatsApp"));
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert!(sent.lock().unwrap().is_empty());
        // Calls off, no source: the watch stops.
        b.watch(json!({ "rules": [] }), Some(vec![])).unwrap();
        assert!(!b.set_calls(false, Some(vec![])));
        assert!(!w.is_watching());
        assert!(!b.rearm_running());
    }

    #[test]
    fn call_banners_of_denied_unknown_or_ifa_apps_dropped() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, _) = banners(w.clone());
        let calls = with_calls(&b);
        b.set_calls(true, Some(vec!["net.whatsapp.whatsapp".into()]));
        for app in ["WhatsApp", "Ifa", "Inconnue", "Tor Browser"] {
            w.show_read(call_read(app));
        }
        // Denied list not loaded: fail closed.
        b.set_calls(true, None);
        w.show_read(call_read("FaceTime"));
        assert!(calls.lock().unwrap().is_empty());
        b.set_calls(true, Some(vec![]));
        w.show_read(call_read("FaceTime"));
        assert_eq!(calls.lock().unwrap().len(), 1);
        // Calls off: a call banner is just a banner again.
        b.set_calls(false, Some(vec![]));
        w.show_read(call_read("FaceTime"));
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn call_banners_only_from_call_apps() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, sent) = banners(w.clone());
        let calls = with_calls(&b);
        b.set_calls(true, Some(vec![]));
        // A web page (any browser) or a plain app drawing « Accepter » / « Refuser »: no call.
        for app in ["Google Chrome", "Notes"] {
            w.show_read(call_read(app));
        }
        assert!(calls.lock().unwrap().is_empty());
        assert!(sent.lock().unwrap().is_empty());
        w.show_read(call_read("FaceTime"));
        w.show_read(call_read("WhatsApp"));
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert!(is_call_app("com.microsoft.teams2"));
        assert!(is_call_app("C:\\Program Files\\Zoom\\bin\\Zoom.exe"));
        assert!(!is_call_app("com.google.chrome"));
        assert!(!is_call_app("chrome.exe"));
    }

    #[test]
    fn press_reaches_the_watch() {
        let w = Arc::new(FakeBannerWatch::new());
        let (b, _) = banners(w.clone());
        b.press(BannerToken(3), 1).unwrap();
        assert_eq!(w.presses(), vec![(BannerToken(3), 1)]);
    }

    #[test]
    fn invalid_rules_refused() {
        let (b, _) = banners(Arc::new(FakeBannerWatch::new()));
        for bad in [
            json!({ "rules": [{ "source": "Gmail!", "names": [], "hosts": [] }] }),
            json!({ "rules": [{ "source": "gmail", "names": [], "hosts": ["Mail.google.com"] }] }),
            json!({ "rules": [{ "source": "gmail", "names": ["a", "b", "c", "d", "e"], "hosts": [] }] }),
            json!({ "rules": [{ "source": "gmail", "names": [], "hosts": [], "extra": 1 }] }),
            json!({ "rules": (0..5).map(|_| json!({ "source": "gmail", "names": [], "hosts": [] })).collect::<Vec<_>>() }),
        ] {
            assert!(b.watch(bad, Some(vec![])).is_err());
        }
    }
}
