//! Meeting notes in the app: start and stop (the band's « Enregistrer » / stop button, the menu
//! bar, or the owner's verified « Ifa, enregistre la réunion »), the live card in the band
//! (timer, level, mic-only mark), the proposal when a meeting app takes the microphone (never a
//! start by itself), and the processing job: transcript by speaker on a background thread below
//! normal priority, handed to the brain (`meeting.ready`, stored in its encrypted database), then
//! the audio deleted. Pending meetings (`<app_data>/meetings/pending.json`) survive a crash and
//! are processed again once the brain is ready.
//!
//! Contract of `ifa_meeting` kept here: the id is pending before `Recorder::start`; `start` runs
//! on the service thread (never the main one); it is reached only from an owner click or the
//! owner's verified voice command (the system-audio prompt may then appear).
//!
//! Privacy: no transcript, title or app name in any log (counts, durations, error kinds only).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{select, unbounded, Receiver, Sender};
use ifa_meeting::{MeetingError, Recording, SystemAudio, Transcript};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Folder of the recordings, under the app data folder.
pub const MEETINGS_DIR: &str = "meetings";
pub const PENDING_FILE: &str = "pending.json";
/// A pending meeting whose processing failed this many times is left for the owner (B5).
pub const MAX_ATTEMPTS: u32 = 3;
/// The band's level while recording.
const LEVEL_EVERY: Duration = Duration::from_millis(150);
/// While a meeting app is in front: how often the microphone is checked, and for how long.
const PROBE_EVERY: Duration = Duration::from_secs(5);
const WATCH_FOR: Duration = Duration::from_secs(15 * 60);
/// One proposal per app in this time, whatever the answer.
const PROPOSAL_COOLDOWN: Duration = Duration::from_secs(30 * 60);
/// The proposal card folds on its own after this long (the band's maximum).
const PROPOSAL_TTL_MS: u64 = 60_000;
/// Longest wait for the brain to store a transcript.
const STORE_TIMEOUT: Duration = Duration::from_secs(60);
/// The owner's model choice for meetings (brain setting, see `models/sttLibrary.ts`).
pub const MODEL_KEY: &str = "transcription.meetings";
/// Most transcript lines sent to the brain (90 min of talk is far below).
pub const MAX_LINES: usize = 5000;

/// Native meeting apps (macOS bundle ids, Windows executables).
pub const MEETING_APPS: [&str; 10] = [
    "us.zoom.xos",
    "com.microsoft.teams2",
    "com.microsoft.teams",
    "com.apple.FaceTime",
    "com.cisco.webexmeetingsapp",
    "com.webex.meetingmanager",
    "zoom.exe",
    "ms-teams.exe",
    "teams.exe",
    "webexmta.exe",
];
/// Browsers, where a meeting is a page (its address is checked).
pub const BROWSERS: [&str; 12] = [
    "com.apple.Safari",
    "com.google.Chrome",
    "com.brave.Browser",
    "company.thebrowser.Browser",
    "org.mozilla.firefox",
    "com.microsoft.edgemac",
    "com.operasoftware.Opera",
    "com.vivaldi.Vivaldi",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
];
/// Hosts of meeting pages.
pub const MEETING_HOSTS: [&str; 5] = [
    "meet.google.com",
    "teams.microsoft.com",
    "teams.live.com",
    "zoom.us",
    "webex.com",
];

fn listed(list: &[&str], app: &str) -> bool {
    list.iter().any(|a| a.eq_ignore_ascii_case(app))
}

pub fn is_meeting_app(app: &str) -> bool {
    listed(&MEETING_APPS, app)
}

pub fn is_browser(app: &str) -> bool {
    listed(&BROWSERS, app)
}

/// An `https` page of a meeting service (the host or one of its subdomains).
pub fn is_meeting_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    let Some(host) = u.host_str() else {
        return false;
    };
    u.scheme() == "https"
        && MEETING_HOSTS
            .iter()
            .any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

// --- pending meetings ---------------------------------------------------------------------------

/// What a stopped recording knew (a crash mid-meeting leaves `None`: read back from the files).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stopped {
    pub seconds: f64,
    pub system_state: String,
    #[serde(default)]
    pub ifa_spans: Vec<(f64, f64)>,
}

/// One meeting whose transcript is not stored yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub id: String,
    pub started_at: u64,
    #[serde(default)]
    pub title: Option<String>,
    /// The meeting app's bundle id or executable, when one was in front.
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub stopped: Option<Stopped>,
    #[serde(default)]
    pub attempts: u32,
}

/// One writer of `pending.json` at a time (the service thread and the processing thread).
static PENDING_LOCK: Mutex<()> = Mutex::new(());

/// The pending meetings; no file is none. An unreadable file is an error: never overwritten, and
/// no sweep runs, so no audio is lost to a corrupt list.
pub fn load_pending(root: &Path) -> io::Result<Vec<Pending>> {
    match std::fs::read(root.join(PENDING_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Written whole to a temporary file (0600), then renamed over the old one.
pub fn save_pending(root: &Path, list: &[Pending]) -> io::Result<()> {
    std::fs::create_dir_all(root)?;
    let tmp = root.join(format!("{PENDING_FILE}.tmp"));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    io::Write::write_all(&mut f, &serde_json::to_vec(list).map_err(io::Error::other)?)?;
    f.sync_all()?;
    std::fs::rename(tmp, root.join(PENDING_FILE))
}

/// Changes the list under the lock.
pub fn edit_pending<T>(root: &Path, f: impl FnOnce(&mut Vec<Pending>) -> T) -> io::Result<T> {
    let _one = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = load_pending(root)?;
    let out = f(&mut list);
    save_pending(root, &list)?;
    Ok(out)
}

fn state_name(s: SystemAudio) -> &'static str {
    match s {
        SystemAudio::Capturing => "capturing",
        SystemAudio::Refused => "refused",
        SystemAudio::Unsupported => "unsupported",
        SystemAudio::Silent => "silent",
    }
}

fn state_of(name: &str) -> SystemAudio {
    match name {
        "refused" => SystemAudio::Refused,
        "unsupported" => SystemAudio::Unsupported,
        "silent" => SystemAudio::Silent,
        _ => SystemAudio::Capturing,
    }
}

/// The recording of a pending meeting, from its folder; `None` without a microphone file.
pub fn recording_of(root: &Path, p: &Pending) -> Option<Recording> {
    let dir = root.join(&p.id);
    let mic = dir.join("mic.wav");
    let len = std::fs::metadata(&mic).ok().filter(|m| m.is_file())?.len();
    let system = Some(dir.join("system.wav")).filter(|s| s.is_file());
    let (seconds, system_state, ifa_spans) = match &p.stopped {
        Some(s) => (s.seconds, state_of(&s.system_state), s.ifa_spans.clone()),
        // Cut short by a crash: 16-bit mono at 16 kHz after a 44-byte header.
        None => (
            len.saturating_sub(44) as f64 / 2.0 / f64::from(ifa_meeting::SAMPLE_RATE),
            if system.is_some() {
                SystemAudio::Capturing
            } else {
                SystemAudio::Refused
            },
            Vec::new(),
        ),
    };
    Some(Recording {
        dir,
        mic,
        system,
        seconds,
        system_state,
        ifa_spans,
    })
}

/// What the files of a meeting with no `stopped` yet tell; `None` without a microphone file.
fn stopped_from_files(root: &Path, p: &Pending) -> Option<Stopped> {
    recording_of(root, p).map(|r| Stopped {
        seconds: r.seconds,
        system_state: state_name(r.system_state).into(),
        ifa_spans: Vec::new(),
    })
}

/// Waits for the owner instead of being processed: cut short by a crash (never stopped), or
/// failed [`MAX_ATTEMPTS`] times.
fn waits(p: &Pending) -> bool {
    p.stopped.is_none() || p.attempts >= MAX_ATTEMPTS
}

/// A meeting the owner may keep (processed again) or discard, for the meetings window.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub id: String,
    pub started_at: u64,
    pub seconds: f64,
    /// Failed too often (else: interrupted by a crash).
    pub failed: bool,
}

/// The meetings waiting for the owner, but the one being recorded (`live`).
pub fn waiting(root: &Path, live: Option<&str>) -> io::Result<Vec<Waiting>> {
    Ok(load_pending(root)?
        .into_iter()
        .filter(|p| waits(p) && Some(p.id.as_str()) != live)
        .map(|p| Waiting {
            seconds: recording_of(root, &p).map_or(0.0, |r| r.seconds),
            failed: p.attempts >= MAX_ATTEMPTS,
            id: p.id,
            started_at: p.started_at,
        })
        .collect())
}

/// A new meeting id: time and randomness, `[0-9a-f-]` only.
pub fn new_id(now_ms: u64) -> String {
    format!("{now_ms:x}-{:08x}", rand::random::<u32>())
}

// --- the proposal -------------------------------------------------------------------------------

/// When a meeting app is in front, checks now and then whether it took the microphone; proposes
/// once per app and cooldown. It never starts anything.
#[derive(Default)]
pub struct Proposer {
    /// (app, in front since, next check).
    watch: Option<(String, Instant, Instant)>,
    proposed: HashMap<String, Instant>,
}

impl Proposer {
    /// An app came to the front.
    pub fn app_front(&mut self, app: &str, now: Instant) {
        let cooling = self
            .proposed
            .get(&app.to_lowercase())
            .is_some_and(|at| now.saturating_duration_since(*at) < PROPOSAL_COOLDOWN);
        self.watch = ((is_meeting_app(app) || is_browser(app)) && !cooling)
            .then(|| (app.to_owned(), now, now + Duration::from_secs(2)));
    }

    pub fn next_check(&self) -> Option<Instant> {
        self.watch.as_ref().map(|w| w.2)
    }

    /// A check: `front` is the app in front now, `mic_by_other` whether another app captures
    /// audio (`None`: this system cannot tell), `meeting_page` whether the browser shows a meeting
    /// page (read only when needed). The app to propose for, if any.
    pub fn check(
        &mut self,
        front: Option<&str>,
        mic_by_other: Option<bool>,
        meeting_page: impl FnOnce() -> bool,
        now: Instant,
    ) -> Option<String> {
        let (app, since, _) = self.watch.clone()?;
        if !front.is_some_and(|f| f.eq_ignore_ascii_case(&app))
            || now.saturating_duration_since(since) > WATCH_FOR
        {
            self.watch = None;
            return None;
        }
        let propose = match mic_by_other {
            Some(true) => !is_browser(&app) || meeting_page(),
            Some(false) => false,
            // No way to tell: a native meeting app in front is enough, a browser never.
            None => is_meeting_app(&app),
        };
        if !propose {
            self.watch = Some((app, since, now + PROBE_EVERY));
            return None;
        }
        self.watch = None;
        self.proposed.insert(app.to_lowercase(), now);
        Some(app)
    }

    /// A calendar meeting starts: true when a proposal may show (once per half hour).
    pub fn calendar(&mut self, now: Instant) -> bool {
        let key = "calendar".to_string();
        if self
            .proposed
            .get(&key)
            .is_some_and(|at| now.saturating_duration_since(*at) < PROPOSAL_COOLDOWN)
        {
            return false;
        }
        self.proposed.insert(key, now);
        true
    }

    pub fn stop_watching(&mut self) {
        self.watch = None;
    }
}

// --- the service ----------------------------------------------------------------------------------

/// How a meeting start was asked for: only the owner's own acts exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// « Enregistrer » in the band, the menu bar or a meeting window.
    Click,
    /// « Ifa, enregistre la réunion », checked against the voiceprint.
    Voice,
}

/// Whether the diarizer told the voices apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voices {
    Ok,
    /// Its files are not installed (or this platform has no diarizer): one voice for the others.
    Missing,
    /// Its files fail their pinned checks: reported, never silently merged.
    Corrupt,
}

impl Voices {
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Missing => "missing",
            Self::Corrupt => "corrupt",
        }
    }
}

/// A meeting being recorded ([`ifa_meeting::Recorder`] in the app).
pub trait LiveRecording: Send {
    fn levels(&self) -> (f32, f32);
    fn system_state(&self) -> SystemAudio;
    fn ifa_speaking(&self, speaking: bool);
    fn stop(self: Box<Self>) -> Result<Recording, MeetingError>;
}

impl LiveRecording for ifa_meeting::Recorder {
    fn levels(&self) -> (f32, f32) {
        ifa_meeting::Recorder::levels(self)
    }
    fn system_state(&self) -> SystemAudio {
        ifa_meeting::Recorder::system_state(self)
    }
    fn ifa_speaking(&self, speaking: bool) {
        ifa_meeting::Recorder::ifa_speaking(self, speaking)
    }
    fn stop(self: Box<Self>) -> Result<Recording, MeetingError> {
        ifa_meeting::Recorder::stop(*self)
    }
}

/// The app in front: its bundle id or executable, its name, its process.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontApp {
    pub id: String,
    pub name: String,
    pub pid: i32,
}

/// Everything the service does outside itself (the app; fakes in tests).
pub trait Deps: Send + Sync {
    fn band(&self, ev: Value);
    /// Opens the microphone and the computer's sound into `dir` (may block about 65 s).
    fn record(&self, dir: &Path) -> Result<Box<dyn LiveRecording>, MeetingError>;
    fn front_app(&self) -> Option<FrontApp>;
    fn mic_by_other(&self) -> Option<bool>;
    /// The focused page of the browser `pid` is a meeting page.
    fn meeting_page(&self, pid: i32) -> bool;
    /// Transcript by speaker (blocking, minutes for a long meeting).
    fn transcribe(&self, rec: &Recording) -> Result<(Transcript, Voices), MeetingError>;
    /// `meeting.ready` to the brain, which stores it in its encrypted database.
    fn store(&self, ready: Value) -> Result<(), String>;
    fn now_ms(&self) -> u64;
    /// Recording started or stopped (the menu bar item follows).
    fn changed(&self) {}
    /// No synthetic input of Ifa's own (screen control, paste) at `now`.
    fn input_quiet(&self, _now: Instant) -> bool {
        true
    }
}

struct Live {
    id: String,
    rec: Box<dyn LiveRecording>,
    /// Card data (app name, icon id, mic-only).
    data: Value,
}

/// Whether a meeting is being recorded (the menu bar item).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub recording: bool,
    pub id: Option<String>,
    pub started_at: Option<u64>,
}

/// The band notice after a meeting (keys of `band/fsm.ts`).
fn notice(key: &str) -> Value {
    json!({ "type": "start", "kind": "notice", "data": { "notice": key } })
}

/// The service's state, driven by one thread ([`run`]); tests call it directly.
pub struct Session {
    deps: Arc<dyn Deps>,
    root: PathBuf,
    live: Option<Live>,
    proposer: Proposer,
    /// Last app the proposal was for: the card's icon when its « Enregistrer » is clicked.
    proposed_app: Option<FrontApp>,
    /// When the proposal card was shown; `None` when none is up.
    proposed_at: Option<Instant>,
    queue: Sender<String>,
    status: Arc<Mutex<Status>>,
}

impl Session {
    pub fn new(
        deps: Arc<dyn Deps>,
        root: PathBuf,
        queue: Sender<String>,
        status: Arc<Mutex<Status>>,
    ) -> Self {
        Self {
            deps,
            root,
            live: None,
            proposer: Proposer::default(),
            proposed_app: None,
            proposed_at: None,
            queue,
            status,
        }
    }

    pub fn recording(&self) -> bool {
        self.live.is_some()
    }

    fn set_status(&self, s: Status) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = s;
        self.deps.changed();
    }

    /// Starts a meeting (owner click or verified voice only: [`Via`]). Blocks while the devices
    /// open (and the system-audio prompt waits); a second start while recording does nothing.
    pub fn start(&mut self, via: Via, title: Option<String>) {
        if self.live.is_some() {
            return;
        }
        self.proposer.stop_watching();
        self.proposed_at = None;
        let app = self
            .proposed_app
            .take()
            .or_else(|| self.deps.front_app())
            .filter(|a| is_meeting_app(&a.id) || is_browser(&a.id));
        let now = self.deps.now_ms();
        let id = new_id(now);
        let pending = Pending {
            id: id.clone(),
            started_at: now,
            title: title.map(|t| t.chars().take(200).collect()),
            app: app.as_ref().map(|a| a.id.clone()),
            stopped: None,
            attempts: 0,
        };
        // Pending first: a crash from here on keeps the audio for processing.
        if let Err(e) = edit_pending(&self.root, |l| l.push(pending)) {
            log::warn!(
                "meeting not started, pending list not written: {}",
                e.kind()
            );
            self.deps.band(notice("meetingFailed"));
            return;
        }
        let mut data = json!({});
        if let Some(a) = &app {
            data = json!({ "app": a.name, "appId": a.id });
        }
        self.deps
            .band(json!({ "type": "start", "kind": "meeting", "data": data }));
        match self.deps.record(&self.root.join(&id)) {
            Ok(rec) => {
                if matches!(
                    rec.system_state(),
                    SystemAudio::Refused | SystemAudio::Unsupported
                ) {
                    data["micOnly"] = true.into();
                    self.deps
                        .band(json!({ "type": "start", "kind": "meeting", "data": data }));
                }
                log::info!(
                    "meeting recording started ({:?}, system {})",
                    via,
                    state_name(rec.system_state())
                );
                self.set_status(Status {
                    recording: true,
                    id: Some(id.clone()),
                    started_at: Some(now),
                });
                self.live = Some(Live { id, rec, data });
            }
            Err(e) => {
                log::warn!("meeting not started: {}", error_kind(&e));
                let _ = edit_pending(&self.root, |l| l.retain(|p| p.id != id));
                let _ = std::fs::remove_dir_all(self.root.join(&id));
                self.deps.band(json!({ "type": "end", "kind": "meeting" }));
                self.deps.band(notice("meetingMic"));
            }
        }
    }

    /// Stops the meeting: files closed, then processed on the background thread.
    pub fn stop(&mut self) {
        let Some(Live { id, rec, .. }) = self.live.take() else {
            return;
        };
        self.set_status(Status::default());
        self.deps.band(json!({ "type": "end", "kind": "meeting" }));
        match rec.stop() {
            Ok(r) => {
                log::info!(
                    "meeting stopped after {:.0} s (system {})",
                    r.seconds,
                    state_name(r.system_state)
                );
                let stopped = Stopped {
                    seconds: r.seconds,
                    system_state: state_name(r.system_state).into(),
                    ifa_spans: r.ifa_spans,
                };
                if let Err(e) = edit_pending(&self.root, |l| {
                    if let Some(p) = l.iter_mut().find(|p| p.id == id) {
                        p.stopped = Some(stopped);
                    }
                }) {
                    log::warn!("meeting end not noted: {}", e.kind());
                }
            }
            // The files read back up to where they were written, but stopped all the same: never
            // offered as interrupted by a crash if processing fails later.
            Err(e) => {
                log::warn!("meeting stopped with an error: {}", error_kind(&e));
                let root = self.root.clone();
                if let Err(e) = edit_pending(&self.root, |l| {
                    if let Some(p) = l.iter_mut().find(|p| p.id == id) {
                        p.stopped = stopped_from_files(&root, p);
                    }
                }) {
                    log::warn!("meeting end not noted: {}", e.kind());
                }
            }
        }
        self.deps.band(notice("meetingProcessing"));
        let _ = self.queue.send(id);
    }

    /// The live level for the band (the louder of the two channels).
    pub fn tick(&mut self) {
        if let Some(live) = &self.live {
            let (mic, system) = live.rec.levels();
            let level = mic.max(system).clamp(0.0, 1.0);
            self.deps.band(json!({ "type": "level", "level": level }));
        }
    }

    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        if self.live.is_some() {
            return Some(now + LEVEL_EVERY);
        }
        self.proposer.next_check()
    }

    pub fn app_front(&mut self, app: &str, now: Instant) {
        if self.live.is_none() {
            self.proposer.app_front(app, now);
        }
    }

    /// The proposal check: shows « Enregistrer cette réunion ? » and nothing more.
    pub fn check(&mut self, now: Instant) {
        if self.live.is_some() || self.proposer.next_check().is_none_or(|t| t > now) {
            return;
        }
        let front = self.deps.front_app();
        let mic = self.deps.mic_by_other();
        let deps = self.deps.clone();
        let pid = front.as_ref().map(|f| f.pid);
        let proposed = self.proposer.check(
            front.as_ref().map(|f| f.id.as_str()),
            mic,
            || pid.is_some_and(|p| deps.meeting_page(p)),
            now,
        );
        if proposed.is_some() {
            if let Some(f) = &front {
                self.deps.band(json!({
                    "type": "start",
                    "kind": "proposal",
                    "data": { "app": f.name, "appId": f.id },
                    "ttlMs": PROPOSAL_TTL_MS,
                }));
            }
            self.proposed_app = front;
            self.proposed_at = Some(now);
        }
    }

    /// A calendar meeting with a video link starts (`meeting.propose`): the same card, no app.
    pub fn propose_calendar(&mut self, now: Instant) {
        if self.live.is_some() || !self.proposer.calendar(now) {
            return;
        }
        self.proposed_app = None;
        self.proposed_at = Some(now);
        self.deps.band(json!({
            "type": "start",
            "kind": "proposal",
            "data": {},
            "ttlMs": PROPOSAL_TTL_MS,
        }));
    }

    /// A card button of the band (already checked by `band_action`).
    /// « Enregistrer » counts only on a card shown for at least `MIN_APPROVE_DELAY` (not one
    /// that just appeared under the cursor), still up, and with no synthetic input of Ifa's own.
    pub fn band_action(&mut self, kind: &str, action: &str, now: Instant) {
        match (kind, action) {
            ("proposal", "record") => {
                let shown = self.proposed_at.is_some_and(|at| {
                    let age = now.saturating_duration_since(at);
                    age >= crate::protected::MIN_APPROVE_DELAY
                        && age < Duration::from_millis(PROPOSAL_TTL_MS)
                });
                if !shown || !self.deps.input_quiet(now) {
                    log::info!(
                        "meeting proposal click ignored (too soon, gone or synthetic input)"
                    );
                    return;
                }
                self.proposed_at = None;
                self.deps.band(json!({ "type": "end", "kind": "proposal" }));
                self.start(Via::Click, None);
            }
            ("proposal", "later") => {
                self.proposed_app = None;
                self.proposed_at = None;
            }
            ("meeting", "stop") => self.stop(),
            _ => {}
        }
    }

    pub fn ifa_speaking(&self, speaking: bool) {
        if let Some(live) = &self.live {
            live.rec.ifa_speaking(speaking);
        }
    }

    /// Pending meetings to process (the brain is ready): all but the live one and those waiting
    /// for the owner ([`waits`]), who is told at launch. At launch, the folders of no pending
    /// meeting are swept first (audio left by a crash after its store).
    pub fn resume(&mut self, sweep: bool) {
        let _one = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let list = match load_pending(&self.root) {
            Ok(l) => l,
            Err(e) => {
                log::warn!("pending meetings unreadable: {}", e.kind());
                return;
            }
        };
        let live = self.live.as_ref().map(|l| l.id.clone());
        if sweep {
            let mut keep: Vec<String> = list.iter().map(|p| p.id.clone()).collect();
            keep.extend(live.clone());
            match ifa_meeting::sweep(
                &self.root,
                ifa_meeting::Retention::DeleteAfterTranscript,
                std::time::SystemTime::now(),
                &keep,
            ) {
                Ok(n) if n > 0 => log::info!("{n} leftover meeting folders removed"),
                Ok(_) => {}
                Err(e) => log::warn!("meeting folders not swept: {}", e.kind()),
            }
        }
        let mut waiting = 0;
        for p in list {
            if Some(&p.id) == live.as_ref() {
                continue;
            }
            if waits(&p) {
                waiting += 1;
            } else {
                let _ = self.queue.send(p.id);
            }
        }
        if sweep && waiting > 0 {
            self.deps.band(notice("meetingWaiting"));
        }
    }

    /// The owner keeps a waiting meeting: processed again, from its files as they are.
    pub fn keep(&mut self, id: &str) {
        let live = self.live.as_ref().map(|l| l.id.clone());
        let root = self.root.clone();
        let kept = edit_pending(&self.root, |l| {
            let p = l
                .iter_mut()
                .find(|p| p.id == id && waits(p) && Some(&p.id) != live.as_ref())?;
            if p.stopped.is_none() {
                // Without audio it stays unstopped: `process` then drops it and tells the owner.
                p.stopped = stopped_from_files(&root, p);
            }
            p.attempts = 0;
            Some(p.id.clone())
        });
        match kept {
            Ok(Some(id)) => {
                self.deps.band(notice("meetingProcessing"));
                let _ = self.queue.send(id);
            }
            Ok(None) => {}
            Err(e) => log::warn!("waiting meeting not kept: {}", e.kind()),
        }
    }

    /// The owner discards a waiting meeting: its audio and its entry go.
    pub fn discard(&mut self, id: &str) {
        let live = self.live.as_ref().map(|l| l.id.clone());
        let gone = edit_pending(&self.root, |l| {
            let at = l
                .iter()
                .position(|p| p.id == id && waits(p) && Some(&p.id) != live.as_ref())?;
            Some(l.remove(at).id)
        });
        match gone {
            Ok(Some(id)) => {
                if let Err(e) = std::fs::remove_dir_all(self.root.join(id)) {
                    log::warn!("discarded meeting audio not removed: {}", e.kind());
                }
            }
            Ok(None) => {}
            Err(e) => log::warn!("waiting meeting not discarded: {}", e.kind()),
        }
    }

    pub fn live_card(&self) -> Option<Value> {
        self.live.as_ref().map(|l| l.data.clone())
    }
}

fn error_kind(e: &MeetingError) -> &'static str {
    match e {
        MeetingError::Io(_) => "io",
        MeetingError::Microphone(_) => "microphone",
        MeetingError::Asr(_) => "asr",
        MeetingError::Store(_) => "store",
    }
}

/// `meeting.ready` params: what the brain stores (the lines are untrusted text).
pub fn ready_params(p: &Pending, rec: &Recording, t: &Transcript, voices: Voices) -> Value {
    let lines: Vec<&ifa_meeting::Line> = t.lines.iter().take(MAX_LINES).collect();
    json!({
        "id": p.id,
        "title": p.title,
        "app": p.app,
        "startedAt": p.started_at,
        "seconds": rec.seconds.max(0.0),
        "systemState": state_name(rec.system_state),
        "speakers": t.speakers,
        "lines": lines,
        "gaps": t.gaps,
        "voices": voices.name(),
    })
}

/// Processes one pending meeting: transcript, stored by the brain, then the audio deleted and the
/// id dropped from the list. A failure keeps everything for the next try (at most
/// [`MAX_ATTEMPTS`]); a pending meeting without audio is dropped, and the owner told.
pub fn process(deps: &dyn Deps, root: &Path, id: &str) {
    let found = edit_pending(root, |l| {
        let p = l.iter_mut().find(|p| p.id == id)?;
        if p.attempts >= MAX_ATTEMPTS {
            return None;
        }
        // Counted before the work: a crash while processing counts too.
        p.attempts += 1;
        Some(p.clone())
    });
    let p = match found {
        Ok(Some(p)) => p,
        Ok(None) => return,
        Err(e) => {
            log::warn!("pending meetings unreadable: {}", e.kind());
            return;
        }
    };
    let Some(rec) = recording_of(root, &p) else {
        log::info!("pending meeting without audio dropped");
        let _ = edit_pending(root, |l| l.retain(|q| q.id != id));
        let _ = std::fs::remove_dir_all(root.join(id));
        deps.band(notice("meetingEmpty"));
        return;
    };
    let started = Instant::now();
    let (transcript, voices) = match deps.transcribe(&rec) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("meeting not transcribed: {}", error_kind(&e));
            deps.band(notice("meetingFailed"));
            return;
        }
    };
    if voices == Voices::Corrupt {
        deps.band(notice("voicesCorrupt"));
    }
    let ready = ready_params(&p, &rec, &transcript, voices);
    let done = ifa_meeting::finish(
        &rec,
        &transcript,
        ifa_meeting::Retention::DeleteAfterTranscript,
        |_| deps.store(ready),
    );
    match done {
        Ok(()) => {
            let _ = edit_pending(root, |l| l.retain(|q| q.id != id));
            let _ = std::fs::remove_dir(&rec.dir);
            let (lines, speakers) = (transcript.lines.len(), transcript.speakers.len());
            log::info!(
                "meeting notes ready: {} lines, {} speakers, voices {}, in {} s",
                lines,
                speakers,
                voices.name(),
                started.elapsed().as_secs()
            );
            deps.band(notice("meetingReady"));
        }
        Err(e) => {
            log::warn!("meeting notes not stored: {}", error_kind(&e));
            deps.band(notice("meetingFailed"));
        }
    }
}

/// Lowers the calling thread's priority (macOS: utility QoS; Windows: below normal; Linux: nice).
pub fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes only the calling thread's QoS class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    // SAFETY: on Linux, `setpriority(PRIO_PROCESS, 0)` sets the calling thread's nice value.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        // SAFETY: the pseudo-handle of the calling thread, a documented priority value.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

/// The processing thread: one meeting at a time, each id once while queued.
fn run_worker(deps: Arc<dyn Deps>, root: PathBuf, jobs: Receiver<String>) {
    lower_thread_priority();
    let mut seen = HashSet::new();
    while let Ok(id) = jobs.recv() {
        if !seen.insert(id.clone()) {
            continue;
        }
        process(deps.as_ref(), &root, &id);
        seen.remove(&id);
        // Whatever came in meanwhile for the same ids is handled by their next resume.
        while let Ok(again) = jobs.try_recv() {
            if again != id {
                process(deps.as_ref(), &root, &again);
            }
        }
    }
}

// --- voice --------------------------------------------------------------------------------------

/// What a spoken command asks of the meeting service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spoken {
    Start,
    Stop,
}

fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect()
}

/// « (Ifa,) enregistre la réunion » / « arrête l'enregistrement »: an order that begins the
/// command, never a question (« qu'a-t-on enregistré ? »).
pub fn spoken_command(text: &str) -> Option<Spoken> {
    if text.trim_end().ends_with('?') {
        return None;
    }
    let folded = fold(text);
    let mut words: Vec<&str> = folded.split_whitespace().collect();
    if words.first() == Some(&"ifa") {
        words.remove(0);
    }
    let polite = [
        ["tu", "peux"],
        ["peux", "tu"],
        ["vous", "pouvez"],
        ["pouvez", "vous"],
    ];
    if words.len() >= 2 && polite.iter().any(|p| words[..2] == p[..]) {
        words.drain(..2);
    }
    let (verb, rest) = words.split_first()?;
    let rest = &rest[..rest.len().min(4)];
    let about = |nouns: &[&str]| rest.iter().any(|w| nouns.contains(w));
    if ["enregistre", "enregistrez", "enregistrer"].contains(verb)
        && about(&["reunion", "visio", "appel", "conversation"])
    {
        return Some(Spoken::Start);
    }
    if [
        "arrete", "arretez", "arreter", "stoppe", "stop", "termine", "coupe",
    ]
    .contains(verb)
        && about(&["enregistrement", "reunion"])
    {
        return Some(Spoken::Stop);
    }
    None
}

// --- in the app ---------------------------------------------------------------------------------

enum Msg {
    Start(Via, Option<String>),
    Stop,
    AppFront(String),
    Action(String, String, Instant),
    IfaSpeaking(bool),
    Resume(bool),
    Propose,
    Keep(String),
    Discard(String),
}

/// Managed state: messages to the service thread.
pub struct MeetingService {
    tx: Sender<Msg>,
    root: PathBuf,
    status: Arc<Mutex<Status>>,
    resumed: std::sync::atomic::AtomicBool,
}

impl MeetingService {
    pub fn start(app: &tauri::AppHandle) -> Self {
        use tauri::Manager;
        let root = app
            .path()
            .app_data_dir()
            .map(|d| d.join(MEETINGS_DIR))
            .unwrap_or_default();
        let deps: Arc<dyn Deps> = Arc::new(app_deps::AppDeps::new(app));
        let status = Arc::new(Mutex::new(Status::default()));
        let (jobs_tx, jobs_rx) = unbounded();
        let (tx, rx) = unbounded();
        {
            let (deps, root) = (deps.clone(), root.clone());
            std::thread::Builder::new()
                .name("ifa-meeting-process".into())
                .spawn(move || run_worker(deps, root, jobs_rx))
                .expect("meeting processing thread");
        }
        let session = Session::new(deps, root.clone(), jobs_tx, status.clone());
        std::thread::Builder::new()
            .name("ifa-meeting".into())
            .spawn(move || run(session, rx))
            .expect("meeting thread");
        Self {
            tx,
            root,
            status,
            resumed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// A band card button, from `band_action` (which checked the band window and the action).
    pub fn band_action(&self, kind: &str, action: &str) {
        if matches!(kind, "proposal" | "meeting") {
            let _ = self
                .tx
                .send(Msg::Action(kind.into(), action.into(), Instant::now()));
        }
    }

    pub fn start_meeting(&self, via: Via, title: Option<String>) {
        let _ = self.tx.send(Msg::Start(via, title));
    }
    pub fn stop_meeting(&self) {
        let _ = self.tx.send(Msg::Stop);
    }
    pub fn app_front(&self, app: &str) {
        let _ = self.tx.send(Msg::AppFront(app.into()));
    }
    pub fn ifa_speaking(&self, speaking: bool) {
        let _ = self.tx.send(Msg::IfaSpeaking(speaking));
    }
    pub fn propose_calendar(&self) {
        let _ = self.tx.send(Msg::Propose);
    }
    /// The brain is ready: pending meetings are processed (the first time, after a sweep).
    pub fn brain_ready(&self) {
        let first = !self.resumed.swap(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.tx.send(Msg::Resume(first));
    }
    pub fn status(&self) -> Status {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn waiting(&self) -> io::Result<Vec<Waiting>> {
        waiting(&self.root, self.status().id.as_deref())
    }
    pub fn keep(&self, id: &str) {
        let _ = self.tx.send(Msg::Keep(id.into()));
    }
    pub fn discard(&self, id: &str) {
        let _ = self.tx.send(Msg::Discard(id.into()));
    }
}

fn run(mut session: Session, msgs: Receiver<Msg>) {
    loop {
        let wait = session
            .deadline(Instant::now())
            .map_or(crossbeam_channel::never(), crossbeam_channel::at);
        select! {
            recv(msgs) -> m => match m {
                Ok(Msg::Start(via, title)) => session.start(via, title),
                Ok(Msg::Stop) => session.stop(),
                Ok(Msg::AppFront(app)) => session.app_front(&app, Instant::now()),
                Ok(Msg::Action(kind, action, at)) => session.band_action(&kind, &action, at),
                Ok(Msg::IfaSpeaking(on)) => session.ifa_speaking(on),
                Ok(Msg::Resume(sweep)) => session.resume(sweep),
                Ok(Msg::Propose) => session.propose_calendar(Instant::now()),
                Ok(Msg::Keep(id)) => session.keep(&id),
                Ok(Msg::Discard(id)) => session.discard(&id),
                Err(_) => return,
            },
            recv(wait) -> _ => {
                session.tick();
                session.check(Instant::now());
            }
        }
    }
}

/// A verified spoken command for the meetings: handled here (true), never sent to the agent.
pub fn route_utterance(app: &tauri::AppHandle, text: &str) -> bool {
    use tauri::Manager;
    let (Some(cmd), Some(service)) = (spoken_command(text), app.try_state::<MeetingService>())
    else {
        return false;
    };
    match cmd {
        Spoken::Start => service.start_meeting(Via::Voice, None),
        Spoken::Stop => service.stop_meeting(),
    }
    true
}

mod commands;
pub use commands::*;

mod app_deps {
    use super::*;
    use crate::brain::Supervisor;
    use ifa_meeting::Diarize;
    use ifa_voice::{
        verified_whispers, Lang, ModelPaths, Parakeet, SpeakerModel, Stt, TimedTranscriber,
        TimedWord, Turn, VoiceError, MIN_EMBED_SAMPLES,
    };
    use tauri::{AppHandle, Manager};

    pub struct AppDeps {
        app: AppHandle,
    }

    impl AppDeps {
        pub fn new(app: &AppHandle) -> Self {
            Self { app: app.clone() }
        }

        fn paths(&self) -> ModelPaths {
            let dir = self
                .app
                .path()
                .app_data_dir()
                .map(|d| crate::voice::models_dir(&d))
                .unwrap_or_default();
            ModelPaths { dir }
        }
    }

    impl AppDeps {
        /// The owner's choice for meetings, if it is installed and runs on this build.
        fn chosen_model(&self, paths: &ModelPaths) -> Option<&'static ifa_voice::SttModel> {
            let supervisor = self.app.try_state::<Supervisor>()?;
            let call = supervisor.call("settings.get", json!({ "key": MODEL_KEY }));
            let v =
                tauri::async_runtime::block_on(tokio::time::timeout(Duration::from_secs(5), call))
                    .ok()?
                    .ok()?;
            let m = ifa_voice::stt_model(v.get("value")?.as_str()?)?;
            (m.runtime_available() && m.paths(paths).iter().all(|p| p.is_file())).then_some(m)
        }
    }

    fn threads() -> u32 {
        std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1).clamp(1, 4) as u32)
            .unwrap_or(2)
    }

    /// The owner's meeting model (`transcription.meetings`) when installed, else Parakeet where
    /// its files are there (and the platform runs it), else the first verified whisper.
    enum Asr {
        Chosen(Box<dyn TimedTranscriber>),
        Parakeet(Parakeet),
        Whisper(Stt),
    }

    impl TimedTranscriber for Asr {
        fn transcribe_timed(
            &mut self,
            pcm: &[f32],
            lang: Lang,
        ) -> Result<Vec<TimedWord>, VoiceError> {
            match self {
                Self::Chosen(m) => m.transcribe_timed(pcm, lang),
                Self::Parakeet(p) => p.transcribe_timed(pcm, lang),
                Self::Whisper(w) => w.transcribe_timed(pcm, lang),
            }
        }
        fn unload_if_idle(&mut self, idle: Duration) {
            match self {
                Self::Chosen(m) => m.unload_if_idle(idle),
                Self::Parakeet(p) => p.unload_if_idle(idle),
                Self::Whisper(w) => TimedTranscriber::unload_if_idle(w, idle),
            }
        }
    }

    /// The diarizer, remembering why it could not run.
    struct Voiced {
        inner: ifa_voice::Diarizer,
        failed: Option<Voices>,
    }

    impl Diarize for Voiced {
        fn diarize(&mut self, pcm: &[f32]) -> Result<Vec<Turn>, VoiceError> {
            let r = self.inner.diarize(pcm);
            if let Err(e) = &r {
                self.failed = Some(match e {
                    VoiceError::InvalidModel(_) => Voices::Corrupt,
                    _ => Voices::Missing,
                });
                log::warn!("voices not separated: {}", diarizer_error(e));
            }
            r
        }
    }

    fn diarizer_error(e: &VoiceError) -> &'static str {
        match e {
            VoiceError::ModelMissing(_) => "model missing",
            VoiceError::InvalidModel(_) => "model refused",
            _ => "error",
        }
    }

    impl Deps for AppDeps {
        fn band(&self, ev: Value) {
            crate::band::band_show(&self.app, ev);
        }

        fn record(&self, dir: &Path) -> Result<Box<dyn LiveRecording>, MeetingError> {
            Ok(Box::new(ifa_meeting::Recorder::start(dir)?))
        }

        fn front_app(&self) -> Option<FrontApp> {
            let front = ifa_screen::default_windows().frontmost().ok()??;
            let id = front
                .bundle_id
                .clone()
                .unwrap_or_else(|| front.name.clone());
            (!id.is_empty()).then_some(FrontApp {
                id,
                name: front.name,
                pid: front.pid,
            })
        }

        fn mic_by_other(&self) -> Option<bool> {
            self.app
                .try_state::<Arc<crate::core_api::CoreApi>>()?
                .quiet_now()
                .mic_in_use_by_other
        }

        fn meeting_page(&self, pid: i32) -> bool {
            match ifa_screen::default_windows().focused_window_url(pid) {
                ifa_screen::WebUrl::Url(u) => is_meeting_url(&u),
                ifa_screen::WebUrl::Urls(us) => us.iter().any(|u| is_meeting_url(u)),
                _ => false,
            }
        }

        fn transcribe(&self, rec: &Recording) -> Result<(Transcript, Voices), MeetingError> {
            let paths = self.paths();
            let parakeet =
                ifa_voice::PARAKEET_SUPPORTED && paths.parakeet().iter().all(|p| p.is_file());
            // Models without word times (Canary, Moonshine, Cohere) spread them over each
            // chunk: speakers are then placed less precisely.
            let mut asr = if let Some(m) = self.chosen_model(&paths) {
                Asr::Chosen(ifa_voice::timed_transcriber(m, &paths, threads()))
            } else if parakeet {
                Asr::Parakeet(Parakeet::new(&paths, threads()))
            } else {
                let sizes =
                    verified_whispers(&paths).map_err(|e| MeetingError::Asr(e.to_string()))?;
                let size = *sizes
                    .first()
                    .ok_or_else(|| MeetingError::Asr("no recogniser installed".into()))?;
                Asr::Whisper(Stt::new(&paths, size, threads()))
            };
            let mut diar = Voiced {
                inner: ifa_voice::Diarizer::new(&paths, threads()),
                failed: None,
            };
            // « Vous » from the owner's voiceprint, when there is one and the embedder loads.
            let profile = self
                .app
                .try_state::<crate::voice::VoiceHub>()
                .and_then(|h| h.owner_profile());
            let mut model = profile
                .as_ref()
                .and_then(|_| SpeakerModel::new(&paths).ok());
            let mut check = |pcm: &[f32]| -> Option<bool> {
                let (print, t) = profile.as_ref()?;
                if pcm.len() < MIN_EMBED_SAMPLES {
                    return None;
                }
                let emb = model.as_mut()?.embed(pcm).ok()?;
                let (_, score) = ifa_voice::verify(print, &emb, t.accept);
                if score >= t.accept {
                    Some(true)
                } else if score < t.stop {
                    Some(false)
                } else {
                    None
                }
            };
            let owner: Option<ifa_meeting::OwnerCheck> =
                profile.is_some().then_some(&mut check as _);
            let t = ifa_meeting::transcribe_recording(rec, &mut asr, &mut diar, Lang::Auto, owner)?;
            Ok((t, diar.failed.unwrap_or(Voices::Ok)))
        }

        fn store(&self, ready: Value) -> Result<(), String> {
            let supervisor = self.app.try_state::<Supervisor>().ok_or("brain absent")?;
            let call = supervisor.call("meeting.ready", ready);
            match tauri::async_runtime::block_on(tokio::time::timeout(STORE_TIMEOUT, call)) {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("brain late".into()),
            }
        }

        fn now_ms(&self) -> u64 {
            crate::system_events::now_ms()
        }

        fn changed(&self) {
            crate::tray::refresh(&self.app);
        }

        fn input_quiet(&self, now: Instant) -> bool {
            self.app
                .try_state::<Arc<crate::core_api::CoreApi>>()
                .is_some_and(|core| core.screen().input_quiet(now))
        }
    }
}

#[cfg(test)]
mod tests;
