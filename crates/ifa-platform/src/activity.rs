//! Activity tracking: focus changes from the OS (event-driven, no polling) turned into closed
//! app/window sessions. The aggregation is pure; only the tracker touches the OS.

use std::sync::Arc;

use serde::Serialize;

use crate::Result;

/// What the OS reports. Times are milliseconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusChange {
    /// An app came to the front (or the screen woke up with it in front).
    Focus {
        at_ms: u64,
        app: String,
        bundle_id: String,
        title: Option<String>,
    },
    /// The front window's title changed (or another window of the same app took focus).
    Title { at_ms: u64, title: Option<String> },
    /// Screen asleep or locked, session switched away, or nothing worth tracking in front.
    Idle { at_ms: u64 },
    /// No input for a while (`at_ms` = the last input): the session ends there, but the front
    /// app is remembered for [`FocusChange::Resume`].
    InputIdle { at_ms: u64 },
    /// Input came back after an [`FocusChange::InputIdle`]: the remembered front app reopens.
    Resume { at_ms: u64 },
}

/// Removes the OS observers when dropped.
pub trait TrackerGuard: Send {}

/// Whether the front window's title of an app (by bundle id) may be read at all.
pub type TitleGate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub trait ActivityTracker: Send + Sync {
    /// Starts observing; `sink` receives every change until the guard is dropped. Window titles
    /// are read only for apps `may_read_title` accepts.
    fn start(
        &self,
        sink: Arc<dyn Fn(FocusChange) + Send + Sync>,
        may_read_title: TitleGate,
    ) -> Result<Box<dyn TrackerGuard>>;
    /// Seconds since the last keyboard, mouse or trackpad input (no permission needed);
    /// `None` where unsupported.
    fn idle_seconds(&self) -> Option<f64>;
}

/// Private browsing and banking windows: never tracked (case- and accent-insensitive substring).
pub const DEFAULT_NEVER_TITLE_PATTERNS: [&str; 8] = [
    "navigation privée",
    "fenêtre privée",
    "private browsing",
    "private window",
    "inprivate",
    "incognito",
    "banque",
    "bank",
];

/// Sessions that match are dropped whole. Bundle entries also cover their helpers and
/// variants (`<entry>.…`), case-insensitively.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackFilter {
    pub never_bundle_ids: Vec<String>,
    pub never_title_patterns: Vec<String>,
    /// Legba's denied apps (bundle ids), kept by the core.
    pub denied_bundle_ids: Vec<String>,
}

impl TrackFilter {
    /// Title patterns only: the core adds the never-tracked apps (its floor) and denied apps.
    pub fn defaults() -> Self {
        Self {
            never_bundle_ids: Vec::new(),
            never_title_patterns: DEFAULT_NEVER_TITLE_PATTERNS.map(String::from).to_vec(),
            denied_bundle_ids: Vec::new(),
        }
    }

    pub fn blocks_app(&self, bundle_id: &str) -> bool {
        let bundle_id = bundle_id.trim().to_ascii_lowercase();
        self.never_bundle_ids
            .iter()
            .chain(&self.denied_bundle_ids)
            .map(|id| id.trim().to_ascii_lowercase())
            .any(|id| {
                !id.is_empty()
                    && bundle_id
                        .strip_prefix(&id)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
    }

    /// The session (as queued) would be dropped by this filter.
    pub fn blocks_session(&self, s: &ActivitySessionOut) -> bool {
        self.blocks_app(&s.bundle_id) || self.blocks_title(s.title.as_deref())
    }

    fn blocks_title(&self, title: Option<&str>) -> bool {
        let Some(title) = title else { return false };
        let title = fold(title);
        self.never_title_patterns
            .iter()
            .map(|p| fold(p))
            .any(|p| !p.is_empty() && title.contains(&p))
    }
}

/// Lowercase without accents (precomposed Latin letters and combining marks).
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let base = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'ç' | 'ć' | 'č' => "c",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => "i",
            'ñ' | 'ń' | 'ň' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
            'ý' | 'ÿ' => "y",
            'œ' => "oe",
            'æ' => "ae",
            'ß' => "ss",
            '\u{0300}'..='\u{036F}' => "",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(base);
    }
    out
}

/// Unicode format characters (category Cf: bidi controls, zero-width marks, tags…).
fn is_format(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}'
        | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}' | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{110BD}' | '\u{110CD}'
        | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// At most `max` UTF-16 units (how the protocol counts), cut on a character boundary.
fn take_utf16(s: &str, max: usize) -> String {
    let mut units = 0;
    s.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// Without control/format characters, trimmed, at most `max` UTF-16 units; `None` when empty.
fn clean(s: &str, max: usize) -> Option<String> {
    let kept: String = s
        .chars()
        .filter(|&c| !c.is_control() && !is_format(c))
        .collect();
    let out = take_utf16(kept.trim(), max);
    let out = out.trim_end().to_string();
    (!out.is_empty()).then_some(out)
}

pub const TITLE_MAX_CHARS: usize = 300;
const APP_MAX_CHARS: usize = 128;
const BUNDLE_ID_MAX_CHARS: usize = 255;
/// Shorter sessions are dropped.
pub const MIN_SESSION_MS: u64 = 5_000;
/// Title changes closer than this replace the title instead of starting a new session.
pub const TITLE_COLLAPSE_MS: u64 = 2_000;

/// A closed session, shaped like the protocol `ActivitySession`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivitySessionOut {
    pub app: String,
    pub bundle_id: String,
    pub title: Option<String>,
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone)]
struct Open {
    app: String,
    bundle_id: String,
    title: Option<String>,
    start: u64,
    title_at: u64,
    /// A title seen during the session matched the never-list.
    blocked: bool,
}

/// Turns focus changes into closed sessions.
#[derive(Debug, Default)]
pub struct SessionAggregator {
    pub filter: TrackFilter,
    open: Option<Open>,
    /// Front app remembered during input idle (reopened by `Resume`).
    paused: Option<Open>,
}

impl SessionAggregator {
    pub fn new(filter: TrackFilter) -> Self {
        Self {
            filter,
            open: None,
            paused: None,
        }
    }

    /// Feeds one change; returns the session it closed, if it is kept.
    pub fn push(&mut self, change: FocusChange) -> Option<ActivitySessionOut> {
        match change {
            FocusChange::Focus {
                at_ms,
                app,
                bundle_id,
                title,
            } => {
                let closed = self.close(at_ms);
                self.paused = None;
                let title = title.as_deref().and_then(|t| clean(t, TITLE_MAX_CHARS));
                self.open = clean(&app, APP_MAX_CHARS).map(|app| Open {
                    blocked: self.filter.blocks_title(title.as_deref()),
                    app,
                    bundle_id: take_utf16(&bundle_id, BUNDLE_ID_MAX_CHARS),
                    title,
                    start: at_ms,
                    title_at: at_ms,
                });
                closed
            }
            FocusChange::Idle { at_ms } => {
                // Wake and unlock send a fresh Focus: nothing to remember.
                self.paused = None;
                self.close(at_ms)
            }
            FocusChange::InputIdle { at_ms } => {
                if let Some(open) = &self.open {
                    self.paused = Some(open.clone());
                }
                self.close(at_ms)
            }
            FocusChange::Resume { at_ms } => {
                if let (None, Some(front)) = (&self.open, self.paused.take()) {
                    self.open = Some(Open {
                        start: at_ms,
                        title_at: at_ms,
                        ..front
                    });
                }
                None
            }
            FocusChange::Title { at_ms, title } => {
                let title = title.as_deref().and_then(|t| clean(t, TITLE_MAX_CHARS));
                let blocked = self.filter.blocks_title(title.as_deref());
                if self.open.is_none() {
                    // Idle: the remembered front takes the new title (and keeps a private latch).
                    if let Some(front) = self.paused.as_mut() {
                        front.blocked |= blocked;
                        front.title = title;
                    }
                    return None;
                }
                let open = self.open.as_mut()?;
                if open.title == title {
                    return None;
                }
                // Private state belongs to the window: a later title without the marker (a new
                // tab) does not clear it until the next Focus or Idle.
                let blocked = blocked || open.blocked;
                // Rapid changes, or a segment too short to keep, only rename the session.
                if at_ms.saturating_sub(open.title_at) < TITLE_COLLAPSE_MS
                    || at_ms.saturating_sub(open.start) < MIN_SESSION_MS
                {
                    open.title = title;
                    open.title_at = at_ms;
                    open.blocked = blocked;
                    return None;
                }
                let (app, bundle_id) = (open.app.clone(), open.bundle_id.clone());
                let closed = self.close(at_ms);
                self.open = Some(Open {
                    app,
                    bundle_id,
                    title,
                    start: at_ms,
                    title_at: at_ms,
                    blocked,
                });
                closed
            }
        }
    }

    /// Closes the open session at `at_ms` and reopens the same app and title there (periodic
    /// flush; the brain joins the pieces). Nothing while the open session is still too short.
    pub fn cut(&mut self, at_ms: u64) -> Option<ActivitySessionOut> {
        let open = self.open.as_ref()?;
        if at_ms < open.start.saturating_add(MIN_SESSION_MS) {
            return None;
        }
        let next = Open {
            start: at_ms,
            title_at: at_ms,
            ..open.clone()
        };
        let closed = self.close(at_ms);
        self.open = Some(next);
        closed
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Forgets the open session without emitting it (tracking stopped).
    pub fn discard(&mut self) {
        self.open = None;
        self.paused = None;
    }

    fn close(&mut self, at_ms: u64) -> Option<ActivitySessionOut> {
        let open = self.open.take()?;
        if at_ms < open.start.saturating_add(MIN_SESSION_MS)
            || open.blocked
            || self.filter.blocks_app(&open.bundle_id)
            || self.filter.blocks_title(open.title.as_deref())
        {
            return None;
        }
        Some(ActivitySessionOut {
            app: open.app,
            bundle_id: open.bundle_id,
            title: open.title,
            start: open.start,
            end: at_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn focus(at_ms: u64, app: &str, bundle_id: &str, title: Option<&str>) -> FocusChange {
        FocusChange::Focus {
            at_ms,
            app: app.into(),
            bundle_id: bundle_id.into(),
            title: title.map(String::from),
        }
    }

    fn title(at_ms: u64, t: &str) -> FocusChange {
        FocusChange::Title {
            at_ms,
            title: Some(t.into()),
        }
    }

    fn agg() -> SessionAggregator {
        let mut filter = TrackFilter::defaults();
        filter.never_bundle_ids = vec!["com.bitwarden.desktop".into()];
        SessionAggregator::new(filter)
    }

    fn at(s: Option<ActivitySessionOut>) -> Option<(Option<String>, u64, u64)> {
        s.map(|s| (s.title, s.start, s.end))
    }

    #[test]
    fn idle_end_is_last_input() {
        let mut a = agg();
        a.push(focus(0, "Notes", "com.apple.Notes", Some("Courses")));
        let s = a.push(FocusChange::InputIdle { at_ms: 120_000 });
        assert_eq!(at(s), Some((Some("Courses".into()), 0, 120_000)));
        // Nothing open while idle.
        assert_eq!(a.push(FocusChange::InputIdle { at_ms: 400_000 }), None);
        assert_eq!(a.cut(500_000), None);
    }

    #[test]
    fn resume_after_idle_reopens_front() {
        let mut a = agg();
        a.push(focus(0, "Safari", "com.apple.Safari", Some("A")));
        a.push(FocusChange::InputIdle { at_ms: 60_000 });
        // A title change while idle is remembered.
        assert_eq!(a.push(title(100_000, "B")), None);
        assert_eq!(a.push(FocusChange::Resume { at_ms: 400_000 }), None);
        let s = a.push(FocusChange::Idle { at_ms: 460_000 }).unwrap();
        assert_eq!(
            (s.app.as_str(), s.title.as_deref(), s.start, s.end),
            ("Safari", Some("B"), 400_000, 460_000)
        );
        // Resume with something already open (a Focus came first) changes nothing.
        a.push(focus(500_000, "Notes", "com.apple.Notes", None));
        assert_eq!(a.push(FocusChange::Resume { at_ms: 510_000 }), None);
        let s = a.push(FocusChange::Idle { at_ms: 560_000 }).unwrap();
        assert_eq!((s.app.as_str(), s.start), ("Notes", 500_000));
    }

    #[test]
    fn sleep_or_lock_forgets_the_front() {
        let mut a = agg();
        a.push(focus(0, "Notes", "com.apple.Notes", None));
        a.push(FocusChange::InputIdle { at_ms: 60_000 });
        a.push(FocusChange::Idle { at_ms: 70_000 });
        assert_eq!(a.push(FocusChange::Resume { at_ms: 400_000 }), None);
        assert_eq!(a.push(FocusChange::Idle { at_ms: 500_000 }), None);
    }

    #[test]
    fn private_latch_survives_idle_and_cut() {
        let mut a = agg();
        a.push(focus(
            0,
            "Safari",
            "com.apple.Safari",
            Some("Navigation privée"),
        ));
        a.push(FocusChange::InputIdle { at_ms: 60_000 });
        a.push(FocusChange::Resume { at_ms: 400_000 });
        assert_eq!(a.cut(500_000), None);
        a.push(title(560_000, "Accueil"));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 600_000 }), None);
    }

    #[test]
    fn cut_splits_and_reopens() {
        let mut a = agg();
        a.push(focus(0, "Notes", "com.apple.Notes", Some("X")));
        // Too short to cut: the open session keeps its start.
        assert_eq!(a.cut(3_000), None);
        assert_eq!(at(a.cut(300_000)), Some((Some("X".into()), 0, 300_000)));
        assert_eq!(
            at(a.cut(600_000)),
            Some((Some("X".into()), 300_000, 600_000))
        );
        assert_eq!(
            at(a.push(FocusChange::Idle { at_ms: 610_000 })),
            Some((Some("X".into()), 600_000, 610_000))
        );
    }

    #[test]
    fn excluded_bundle_and_helpers_never_span() {
        let mut a = agg();
        a.filter.never_bundle_ids = vec!["com.dashlane".into(), "COM.1password.1password".into()];
        for bundle in [
            "com.dashlane.Dashlane",
            "com.dashlane",
            "com.1password.1password.helper",
        ] {
            a.push(focus(0, "X", bundle, None));
            assert_eq!(
                a.push(FocusChange::Idle { at_ms: 60_000 }),
                None,
                "{bundle}"
            );
        }
        // A longer name is another vendor.
        a.push(focus(0, "X", "com.dashlanefake", None));
        assert!(a.push(FocusChange::Idle { at_ms: 60_000 }).is_some());
        a.filter.denied_bundle_ids = vec!["com.apple.terminal".into()];
        a.push(focus(0, "X", "com.apple.Terminal.helper", None));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
    }

    #[test]
    fn aggregator_closes_on_switch() {
        let mut a = agg();
        assert_eq!(
            a.push(focus(0, "Notes", "com.apple.Notes", Some("Courses"))),
            None
        );
        let s = a
            .push(focus(10_000, "Safari", "com.apple.Safari", None))
            .unwrap();
        assert_eq!(
            s,
            ActivitySessionOut {
                app: "Notes".into(),
                bundle_id: "com.apple.Notes".into(),
                title: Some("Courses".into()),
                start: 0,
                end: 10_000,
            }
        );
    }

    #[test]
    fn short_sessions_dropped() {
        let mut a = agg();
        a.push(focus(0, "Notes", "com.apple.Notes", None));
        assert_eq!(
            a.push(focus(3_000, "Safari", "com.apple.Safari", None)),
            None
        );
        // A clock that went backwards never yields a session.
        assert_eq!(a.push(focus(1_000, "Notes", "com.apple.Notes", None)), None);
    }

    #[test]
    fn title_changes_collapse() {
        let mut a = agg();
        a.push(focus(0, "Safari", "com.apple.Safari", Some("A")));
        assert_eq!(
            a.push(title(10_000, "B")),
            Some(ActivitySessionOut {
                app: "Safari".into(),
                bundle_id: "com.apple.Safari".into(),
                title: Some("A".into()),
                start: 0,
                end: 10_000,
            })
        );
        for (at, t) in [(10_500, "C"), (11_000, "D"), (11_500, "E")] {
            assert_eq!(a.push(title(at, t)), None);
        }
        let s = a.push(FocusChange::Idle { at_ms: 30_000 }).unwrap();
        assert_eq!(
            (s.title.as_deref(), s.start, s.end),
            (Some("E"), 10_000, 30_000)
        );
    }

    #[test]
    fn same_title_is_not_a_change() {
        let mut a = agg();
        a.push(focus(0, "Safari", "com.apple.Safari", Some("A")));
        assert_eq!(a.push(title(20_000, "A")), None);
        let s = a.push(FocusChange::Idle { at_ms: 30_000 }).unwrap();
        assert_eq!((s.start, s.end), (0, 30_000));
    }

    #[test]
    fn never_list_drops_session() {
        let mut a = agg();
        a.push(focus(0, "Bitwarden", "com.bitwarden.desktop", None));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
        a.push(focus(
            0,
            "Safari",
            "com.apple.Safari",
            Some("Fenêtre privée — Safari"),
        ));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
        a.push(focus(
            0,
            "Safari",
            "com.apple.Safari",
            Some("BANQUE en ligne"),
        ));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
        // Accents in the title do not hide a pattern, and the whole session is dropped even
        // when the private title was only seen for a moment.
        a.push(focus(0, "Safari", "com.apple.Safari", Some("Accueil")));
        a.push(title(500, "Navigation PRIVEE"));
        a.push(title(1_000, "Accueil"));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
        a.push(focus(
            0,
            "Brave",
            "com.brave.Browser",
            Some("Mode Incognito"),
        ));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
    }

    #[test]
    fn private_window_stays_blocked_across_title_changes() {
        let mut a = agg();
        a.push(focus(
            0,
            "Safari",
            "com.apple.Safari",
            Some("Navigation privée"),
        ));
        // Long enough apart to split: the new segment has no marker in its title.
        assert_eq!(a.push(title(30_000, "Recherche")), None);
        assert_eq!(a.push(title(60_000, "Autre page")), None);
        assert_eq!(a.push(FocusChange::Idle { at_ms: 90_000 }), None);
        // A new Focus starts clean.
        a.push(focus(
            100_000,
            "Safari",
            "com.apple.Safari",
            Some("Accueil"),
        ));
        assert!(a.push(FocusChange::Idle { at_ms: 130_000 }).is_some());
    }

    #[test]
    fn denied_app_dropped() {
        let mut a = agg();
        a.filter.denied_bundle_ids = vec!["com.apple.terminal".into()];
        a.push(focus(0, "Terminal", "com.apple.Terminal", None));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
        a.push(focus(0, "Notes", "com.apple.Notes", None));
        assert!(a.push(FocusChange::Idle { at_ms: 60_000 }).is_some());
    }

    #[test]
    fn idle_closes_session() {
        let mut a = agg();
        a.push(focus(0, "Notes", "com.apple.Notes", None));
        let s = a.push(FocusChange::Idle { at_ms: 60_000 }).unwrap();
        assert_eq!((s.start, s.end), (0, 60_000));
        // Nothing open after: later idles and title changes yield nothing.
        assert_eq!(a.push(title(70_000, "X")), None);
        assert_eq!(a.push(FocusChange::Idle { at_ms: 120_000 }), None);
    }

    #[test]
    fn titles_are_cleaned_and_bounded() {
        let mut a = agg();
        let long = format!("\u{202E}a\u{200B}b\u{0007} {}", "x".repeat(400));
        a.push(focus(0, "Notes", "com.apple.Notes", Some(&long)));
        let s = a.push(FocusChange::Idle { at_ms: 60_000 }).unwrap();
        let t = s.title.unwrap();
        assert!(t.starts_with("ab x"));
        assert_eq!(t.chars().count(), TITLE_MAX_CHARS);
        // A title made only of invisible characters is no title.
        a.push(focus(
            0,
            "Notes",
            "com.apple.Notes",
            Some("\u{200B}\u{FEFF} "),
        ));
        assert_eq!(
            a.push(FocusChange::Idle { at_ms: 60_000 }).unwrap().title,
            None
        );
        // An app without a usable name is not tracked.
        a.push(focus(0, "\u{200B}", "com.example.x", None));
        assert_eq!(a.push(FocusChange::Idle { at_ms: 60_000 }), None);
    }

    #[test]
    fn emoji_titles_stay_within_protocol_bounds() {
        let mut a = agg();
        let title = format!("a{}", "😀".repeat(400));
        let app = "🎵".repeat(200);
        let bundle = format!("com.example.{}", "é".repeat(300));
        a.push(focus(0, &app, &bundle, Some(&title)));
        let s = a.push(FocusChange::Idle { at_ms: 60_000 }).unwrap();
        let t = s.title.unwrap();
        // The protocol counts UTF-16 units; never cut inside a surrogate pair.
        assert_eq!(t.encode_utf16().count(), 299);
        assert!(t.starts_with('a') && t.ends_with('😀'));
        assert_eq!(s.app.encode_utf16().count(), 128);
        assert!(s.bundle_id.encode_utf16().count() <= 255);
    }

    #[test]
    fn session_serialises_camel_case() {
        let s = ActivitySessionOut {
            app: "Notes".into(),
            bundle_id: "com.apple.Notes".into(),
            title: None,
            start: 1,
            end: 6_001,
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({
                "app": "Notes", "bundleId": "com.apple.Notes", "title": null,
                "start": 1, "end": 6_001
            })
        );
    }
}
