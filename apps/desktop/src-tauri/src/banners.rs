//! Live notices from the notification banners (`banners.watch`, `notice.banner`).
//!
//! The brain sends the sources the owner watches (Gmail, WhatsApp: switched on and not
//! refused); the core observes the banners only while that list is not empty, and only when
//! Accessibility is already granted (no prompt). Each banner goes to the brain only when it
//! matches a watched source ([`match_banner`]), comes from an app that is not denied, does not
//! look like a one-time code, and at most [`MAX_PER_MINUTE`] times a minute. Banner text never
//! reaches the logs.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ifa_screen::{
    banner_has_code, match_banner, AppAccess, AppInfo, Banner, BannerWatchRule, PrivacyRules,
    UnsupportedBannerWatch, WatchGuard, ALWAYS_PRIVATE_BROWSER_BUNDLES, KNOWN_BROWSER_BUNDLES,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::brain::InboundError;
use crate::core_api::{invalid_params, parse};
use crate::protected::display_text;
pub use crate::screen_api::BrainNotifier;
pub use ifa_screen::BannerWatch;

/// Most banners sent to the brain in any minute.
pub const MAX_PER_MINUTE: usize = 20;
const MAX_RULES: usize = 4;
const MAX_NAMES: usize = 4;
const MAX_HOSTS: usize = 4;
const TITLE_MAX_CHARS: usize = 200;
const BODY_MAX_CHARS: usize = 500;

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
    rate: Mutex<RateCap>,
    notifier: OnceLock<BrainNotifier>,
}

impl Inner {
    /// Kind of the banner's app: `None` when denied, unknown, a private-only browser or Ifa
    /// itself (fail closed); else whether it is a known browser.
    fn app_kind(&self, name: &str) -> Option<AppKind> {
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
        Some(if KNOWN_BROWSER_BUNDLES.contains(&bundle.as_str()) {
            AppKind::Browser
        } else {
            AppKind::App
        })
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
        let Some(kind) = self.app_kind(&b.app_name) else {
            log::debug!("banner of a denied or unknown app dropped");
            return;
        };
        let Some(source) = match_banner(&b, &rules, &[], kind == AppKind::Browser) else {
            return;
        };
        if banner_has_code(&b) {
            log::debug!("banner dropped: looks like a one-time code ({source})");
            return;
        }
        if !self
            .rate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admit(Instant::now())
        {
            log::debug!("banner dropped: more than {MAX_PER_MINUTE} a minute ({source})");
            return;
        }
        let clean = |t: &Option<String>, max: usize| {
            t.as_deref()
                .map(|t| display_text(t, max))
                .filter(|t| !t.trim().is_empty())
        };
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let params = json!({
            "source": source,
            "at": at,
            "title": clean(&b.title, TITLE_MAX_CHARS),
            "subtitle": clean(&b.subtitle, TITLE_MAX_CHARS),
            "body": clean(&b.body, BODY_MAX_CHARS),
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

/// The banner watch held by the core.
pub struct Banners {
    watch: Arc<dyn BannerWatch>,
    inner: Arc<Inner>,
    guard: Mutex<Option<WatchGuard>>,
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
            watch,
            inner: Arc::new(Inner {
                rules: RwLock::default(),
                denied: RwLock::default(),
                resolve,
                bundles: Mutex::default(),
                rate: Mutex::new(RateCap::new(MAX_PER_MINUTE, Duration::from_secs(60))),
                notifier: OnceLock::new(),
            }),
            guard: Mutex::default(),
        }
    }

    /// No banner watch on this system (`active: false`).
    pub fn unsupported(system: &Arc<dyn ifa_platform::SystemControl>) -> Self {
        Self::new(Arc::new(UnsupportedBannerWatch), resolver(system))
    }

    /// Notices go to the brain through `notifier`.
    pub fn with_notifier(self, notifier: BrainNotifier) -> Self {
        if self.inner.notifier.set(notifier).is_err() {
            log::warn!("brain notifier already set for the banners");
        }
        self
    }

    /// The core's denied apps changed (`None`: not loaded).
    pub fn denied_changed(&self, denied: Option<Vec<String>>) {
        *self.inner.denied.write().unwrap_or_else(|e| e.into_inner()) = denied;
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
        let empty = rules.is_empty();
        *self.inner.rules.write().unwrap_or_else(|e| e.into_inner()) = rules;
        let mut guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
        if empty {
            *guard = None;
        } else if guard.is_none() {
            let inner = Arc::clone(&self.inner);
            match self.watch.start(Box::new(move |b| inner.on_banner(b))) {
                Ok(g) => *guard = Some(g),
                Err(e) => log::info!("banner watch not started: {e}"),
            }
        }
        Ok(json!({ "ok": true, "active": guard.is_some() }))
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
        // WhatsApp Web whose message mentions Gmail: WhatsApp (local), never Gmail.
        w.show(shown(
            "Google Chrome",
            Some("web.whatsapp.com"),
            "mail.google.com\nlien",
        ));
        // Dropped: forged origin from a non-browser, host in the body only, no origin,
        // private-only browser.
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
